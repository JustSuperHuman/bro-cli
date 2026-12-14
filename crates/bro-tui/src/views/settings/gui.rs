//! The settings view in the desktop app, in the manner of Windows 11's Settings: the sections down the left as a
//! navigation list (a monochrome icon, the name, what each is at), the open one on the right as a page: its title
//! and what it's for, then its settings as cards (name and help on the left, the control on the right), headed
//! groups, and the Claude launch preview in a read-only box.
//!
//! Everything comes from the view itself, so clicks, keys and the terminal UI agree: the copy, the values and
//! their colours from `blocks` and `summary`; a control selects its row and steps it like enter / ← / → do
//! (`step(±1)`; a segment steps straight to its option), ↺ is `reset`, a section in the list is `go`, and a click
//! on a row selects it while a click on the selected row steps it (the terminal UI's mouse). The wheel scrolls the
//! page and the selection follows it, so it always stays in view.

use super::{Block, BroOpt, CaveOpt, HostOpt, IMAGINE_RECHECK, IMAGINE_WATCH_FOR, Item, RAIN, Row, SECTIONS, Section, SettingsView, SkillOpt, SlopOpt, ToolOpt, UpdOpt, VoiceOpt, WatchOpt, cave_choices, live_mode, open_source, rows, source_link, team_knob};
use super::{DICTATION_SHORTCUTS, MobileOpt, VOICE_REPLIES, dictation_shortcut_index};
use bro_core::config::{Material, TabOverflow};
use crate::app::gui::actions::Action;
use crate::app::gui::kit::brand::{self, Mark};
use crate::app::gui::kit::{self, Cursor, Style, TextBox, Tokens, Ui, radius, size, weight, widgets};
use crate::pane::{Cx, PaneId};
use bro_core::Harness;
use bro_core::claude_env::{KNOBS, Source};
use bro_core::config::{RainMode, Settings};
use bro_gfx::text::{Align, Face};
use bro_gfx::{Color, Fill, Point, Quad, Rect};
use crossterm::event::KeyModifiers;
use ratatui::style::{Modifier, Style as TuiStyle};
use ratatui::text::Span;
use std::cell::RefCell;
use std::time::Instant;

mod account;

// ---------------------------------------------------------------------------------------------- targets

/// The view's background (the wheel scrolls the page; a click does nothing).
const BG: usize = 0;
/// The section list's background (the wheel does nothing there).
const NAV_BG: usize = 1;
/// `NAV + n`: section `n` in the list.
const NAV: usize = 10;
// Each range below holds one target per setting, so it's wider than `rows()` will ever be (over a hundred
// already: the last section's rows ran into the next range when these were 100 apart).
/// `ROW + i`: setting `i` (an index into `rows()`): a click selects it, on the selected one it steps.
const ROW: usize = 1000;
/// `DEC + i`: ‹ (step −1).
const DEC: usize = 2000;
/// `INC + i`: the control itself (switch, value, button, ›): step +1.
const INC: usize = 3000;
/// `RESET + i`: back to the preset / bro's default.
const RESET: usize = 4000;
/// `PRESS + i`: the button beside a ‹ value › (what enter does there: the voice key's "Set key").
const PRESS: usize = 5000;
/// `LINK + i`: the link at the end of a setting's first note (what `u` does there: Remote desktop's update check).
const LINK: usize = 6000;
/// `PICK + i * 16 + j`: option `j` of a segmented setting `i`.
const PICK: usize = 20_000;
/// A source credit beneath a setting; distinct from all segmented control targets.
const SOURCE: usize = 50_000;

// ---------------------------------------------------------------------------------------------- metrics

const NAV_W: f32 = 232.0;
/// a section in the list, and the step from one to the next
const NAV_ROW: f32 = 36.0;
const NAV_PITCH: f32 = 40.0;
/// the page's widest
const MAX_W: f32 = 780.0;
const TOP: f32 = 14.0;
/// the page's title
const TITLE: f32 = 24.0;
/// inside a setting's card
const PAD_X: f32 = 16.0;
const PAD_Y: f32 = 15.0;
/// between two cards of a group
const CARD_GAP: f32 = 4.0;
/// a group heading: room above it, its line, room under it
const SUB_ABOVE: f32 = 26.0;
const SUB_H: f32 = 18.0;
const SUB_BELOW: f32 = 6.0;
/// controls' height
const CTRL_H: f32 = 32.0;
/// A font preview changes its metrics as you cycle; its controls stay put.
const FONT_CTL_W: f32 = 300.0;
/// between a setting's words and its control
const GAP: f32 = 24.0;
/// room kept above / below the selection when it's scrolled into view
const MARGIN: f32 = 14.0;
/// how far one wheel notch scrolls
const NOTCH: f32 = 56.0;

/// The most lines wrapped text takes (the kit cuts wrapped text to one line when it isn't told).
const LINES: Option<usize> = Some(16);

const CHEVRON_L: &str = "\u{F0141}";
const CHEVRON_R: &str = "\u{F0142}";
const RESTORE: &str = "\u{F099B}";
/// before a setting's link (Remote desktop's update check)
const REFRESH: &str = "\u{F0450}";

/// A connected device's mark: a phone, a tablet, a browser on a computer, anything else.
fn device_glyph(form: bro_bridge::devices::Form) -> &'static str {
    use bro_bridge::devices::Form;
    match form {
        Form::Phone => "\u{F011C}",
        Form::Tablet => "\u{F04F6}",
        Form::Computer => "\u{F059F}",
        Form::Unknown => "\u{F0318}",
    }
}

/// A section's mark (Material Design glyphs, the same marks the terminal UI uses; Claude Code has Claude's logo).
fn glyph(s: Section) -> &'static str {
    match s {
        Section::Appearance => "\u{F03D8}",
        Section::Sessions => "\u{F018D}",
        Section::Server => "\u{F048B}",
        Section::Mobile => "\u{F0989}",
        Section::Slop => "\u{F00E2}",
        Section::Voice => "\u{F036C}",
        Section::Caveman => "\u{F08B7}",
        Section::Watchdog => "\u{F0A43}",
        Section::Claude => "\u{F0674}",
        Section::Mod => "\u{F0431}",
        Section::Integrations => "\u{F0463}",
        Section::Skills => "\u{F0335}",
        Section::Quips => "\u{F0674}",
        Section::Sounds => "\u{F057E}",
        Section::Updates => "\u{F02DA}",
    }
}

/// Headings are sentence case: "next Claude launch sets" → "Next Claude launch sets".
fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// A settings card's fill: a step up from the view it sits on.
fn card_fill(t: &Tokens) -> Color {
    if t.light { Color::WHITE } else { t.text.with_alpha(0.04).over(t.surface) }
}

/// Width [`widgets::kbd`] takes for `chord` (one keycap per key, 3px apart).
fn kbd_width(ui: &mut Ui, chord: &str) -> f32 {
    let st = Style::new(size::CAPTION, weight::MEDIUM, ui.t.muted);
    let keys = widgets::chord_keys(chord);
    let caps: f32 = keys.iter().map(|k| (ui.measure(k, st) + 10.0).max(18.0)).sum();
    caps + 3.0 * keys.len().saturating_sub(1) as f32
}

// ---------------------------------------------------------------------------------------------- scroll state

/// Where the page is scrolled: the desktop app's own, the selection itself stays the view's (`sel`).
#[derive(Default)]
struct Look {
    pane: Option<PaneId>,
    /// the section the page shows (another one starts at its top)
    section: Option<usize>,
    /// bumped when another section opens, so its scroll doesn't ease over from the last one's
    visit: u32,
    /// how far the page is scrolled (px)
    scroll: f32,
    /// the most it scrolls (from the last frame)
    max: f32,
    /// the wheel moved the page since the selection last moved: leave it where it is
    free: bool,
    /// the wheel turned since the last frame: bring the selection into view
    wheeled: bool,
    /// the selection the page was last fitted to
    fitted: Option<usize>,
}

thread_local! {
    static LOOK: RefCell<Look> = RefCell::new(Look::default());
}

// ---------------------------------------------------------------------------------------------- contract

/// Draw the view inside its card (`area`: the card's content).
pub(crate) fn draw(v: &mut SettingsView, ui: &mut Ui, area: Rect, cx: &mut Cx) -> bool {
    prepare(v, cx);
    v.normalize_selection(cx);
    let t = ui.t;
    let id = cx.id;
    let all = rows();
    v.sel = v.sel.min(all.len() - 1);
    let section = Section::of(all[v.sel]);
    let si = SECTIONS.iter().position(|s| *s == section).unwrap_or(0);
    let st = cx.svc.settings();

    // the wheel works anywhere over the view
    ui.hit_with(area, Action::View(id, BG), Cursor::Default);

    // the sections down the left, when there's room for them beside the page
    let wide = area.w >= 640.0;
    if wide {
        nav(v, ui, Rect { w: NAV_W, ..area }, si, cx);
    }

    // the page
    let hints_h = if area.h >= 380.0 { 40.0 } else { 0.0 };
    let left = if wide { area.x + NAV_W + 20.0 } else { area.x + 14.0 };
    let col_w = (area.right() - left - 22.0).clamp(200.0, MAX_W);
    // no section list to sit under: the Just Superhuman account as one row under the page
    let account_h = if wide || area.h < 300.0 { 0.0 } else { account::height(ui, col_w, true, cx) + 20.0 };
    let view = Rect::new(left - 4.0, area.y, col_w + 8.0, (area.h - hints_h - account_h).max(40.0));
    let page = lay_out(v, ui, section, si, col_w, wide, &all, &st, cx);
    let max = (page.h - view.h).max(0.0);

    // keep the selection in view, as the terminal UI does, unless the wheel moved the page since
    let mut look = LOOK.with(|l| std::mem::take(&mut *l.borrow_mut()));
    if look.pane != Some(id) {
        look = Look { pane: Some(id), ..Look::default() };
    }
    if look.section != Some(si) {
        (look.section, look.scroll, look.free, look.fitted) = (Some(si), 0.0, false, None);
        look.visit = look.visit.wrapping_add(1);
    }
    if look.fitted != Some(v.sel) {
        look.free = false;
    }
    let at = |i: usize| page.items.iter().find(|x| x.0 == i).map(|x| (x.1, x.2));
    if look.wheeled {
        look.wheeled = false;
        // the selection follows the page: the nearest setting wholly in view
        let (top, bottom) = (look.scroll.clamp(0.0, max), look.scroll.clamp(0.0, max) + view.h);
        if let Some((y, h)) = at(v.sel)
            && (y < top || y + h > bottom)
        {
            let inside: Vec<usize> = page.items.iter().filter(|x| x.1 >= top && x.1 + x.2 <= bottom).map(|x| x.0).collect();
            if let Some(i) = if y < top { inside.first() } else { inside.last() } {
                v.sel = *i;
            }
        }
        look.fitted = Some(v.sel);
    } else if !look.free {
        // the first setting brings the page to its top, the last one to its end (the Claude launch preview),
        // any other is kept in view
        if let Some((y, h)) = at(v.sel) {
            if page.items.first().map(|x| x.0) == Some(v.sel) {
                look.scroll = 0.0;
            } else if page.items.last().map(|x| x.0) == Some(v.sel) {
                look.scroll = max;
            } else if y - MARGIN < look.scroll {
                look.scroll = y - MARGIN;
            } else if y + h + MARGIN > look.scroll + view.h {
                look.scroll = y + h + MARGIN - view.h;
            }
        }
        look.fitted = Some(v.sel);
    }
    look.scroll = look.scroll.clamp(0.0, max);
    look.max = max;
    let offset = ui.ease(("settings-scroll", id, look.visit), look.scroll, 150.0);
    let visit = look.visit;
    LOOK.with(|l| *l.borrow_mut() = look);

    ui.clip(view, 0.0);
    // moving to another section changes the page over
    ui.page(("settings-page", id), visit, |ui| draw_page(v, ui, &page, left, col_w, view.y - offset, view, cx.focused, id));
    // more above / below: the page fades out under the edge
    let surface = t.surface;
    if offset > 0.5 {
        let r = ui.px(Rect::new(view.x, view.y, view.w, 22.0));
        ui.scene.top_glass_quad(Quad::new(r, Fill::Vertical(surface, surface.with_alpha(0.0))));
    }
    if offset < max - 0.5 {
        let r = ui.px(Rect::new(view.x, view.bottom() - 22.0, view.w, 22.0));
        ui.scene.top_glass_quad(Quad::new(r, Fill::Vertical(surface.with_alpha(0.0), surface)));
    }
    ui.unclip();
    let over = ui.hovered(view);
    widgets::scrollbar(ui, Rect::new(view.right() - 2.0, view.y, 12.0, view.h), page.h, view.h, offset, if over { 0.9 } else { 0.45 });
    if account_h > 0.0 {
        ui.hline(left, view.bottom() + 1.0, col_w, t.hairline);
        account::draw(ui, Rect::new(left, view.bottom() + 10.0, col_w, account_h - 20.0), id, true, cx);
    }

    // the keys, quietly
    if hints_h > 0.0 {
        let mut hints = vec![("j/k", "move"), ("tab", "next section"), ("enter/→", "change"), ("←", "back")];
        if v.row() == Row::Voice(VoiceOpt::Key) && bro_voice::Voice::can_capture_hotkey() {
            hints.truncate(2);
            hints.extend([("enter", "press the key"), ("←/→", "pick one")]);
        }
        match v.row() {
            r if team_knob(r) => hints.push(("r", "bro's default")),
            Row::Preset | Row::Knob(_) => hints.push(("r", "reset to preset")),
            Row::Watch(_) | Row::Voice(VoiceOpt::Key | VoiceOpt::Mode | VoiceOpt::Speaker) | Row::Slop(SlopOpt::Wait) => hints.push(("r", "bro's default")),
            _ => {}
        }
        if source_link(v.row()).is_some() {
            hints.push(("o", "original post"));
        }
        if v.row() == Row::Mobile(MobileOpt::Remote) && super::remote::update_link(cx).is_some() {
            hints.push(("u", "check for updates"));
        }
        let y = area.bottom() - 26.0;
        ui.hline(left, y - 13.0, col_w, t.hairline);
        let mut x = left;
        let label = Style::new(size::SMALL, weight::REGULAR, t.muted);
        for (key, what) in hints {
            let need = kbd_width(ui, key) + 6.0 + ui.measure(what, label);
            if x + need > left + col_w {
                break;
            }
            x += widgets::kbd(ui, Point::new(x, y), key) + 6.0;
            let b = ui.line(what, label, None);
            ui.draw(&b, Point::new(x, y + (18.0 - b.h) / 2.0));
            x += b.w + 18.0;
        }
    }
    true
}

/// Target `n` was clicked.
pub(crate) fn click(v: &mut SettingsView, n: usize, _p: Point, _mods: KeyModifiers, _count: u32, cx: &mut Cx) {
    let last = rows().len() - 1;
    match n {
        BG | NAV_BG => {}
        n if (NAV..NAV + SECTIONS.len()).contains(&n) => v.go(SECTIONS[n - NAV]),
        n if (account::FIRST..=account::LAST).contains(&n) => account::click(n, cx),
        n if (SOURCE..SOURCE + last + 1).contains(&n) => open_source(rows()[n - SOURCE], cx),
        // the terminal UI's mouse: a click selects, a click on the selected setting changes it
        n if (ROW..DEC).contains(&n) && n - ROW <= last => {
            if n - ROW == v.sel {
                v.press(cx);
            }
            v.sel = n - ROW;
        }
        n if (DEC..INC).contains(&n) && n - DEC <= last => {
            v.sel = n - DEC;
            v.step(-1, cx);
        }
        n if (INC..RESET).contains(&n) && n - INC <= last => {
            v.sel = n - INC;
            v.step(1, cx);
        }
        n if (RESET..PRESS).contains(&n) && n - RESET <= last => {
            v.sel = n - RESET;
            v.reset(cx);
        }
        n if (PRESS..LINK).contains(&n) && n - PRESS <= last => {
            v.sel = n - PRESS;
            v.press(cx);
        }
        n if (LINK..PICK).contains(&n) && n - LINK <= last => {
            v.sel = n - LINK;
            v.follow(cx);
        }
        n if (PICK..SOURCE).contains(&n) && (n - PICK) / 16 <= last => pick(v, (n - PICK) / 16, (n - PICK) % 16, cx),
        _ => {}
    }
}

/// The wheel over target `n` (None: elsewhere in the view): scrolls the page; the selection follows it.
pub(crate) fn wheel(_v: &mut SettingsView, n: Option<usize>, down: bool, cx: &mut Cx) {
    if n.is_some_and(|n| n == NAV_BG || (NAV..NAV + SECTIONS.len()).contains(&n)) {
        return;
    }
    LOOK.with(|l| {
        let mut l = l.borrow_mut();
        if l.pane != Some(cx.id) {
            return;
        }
        l.scroll = (l.scroll + if down { NOTCH } else { -NOTCH }).clamp(0.0, l.max);
        l.free = true;
        l.wheeled = true;
    });
}

/// What the terminal UI's render does before it draws: look for JustTools, JustImagine and the skill repos' clones
/// once, follow a
/// JustImagine update running in a tab, and say whether a job's spinner needs ticks (`tick_every`).
fn prepare(v: &mut SettingsView, cx: &mut Cx) {
    super::note_settings(&cx.svc.settings());
    if !v.tools_checked {
        v.tools_checked = true;
        cx.svc.check_justtools();
        cx.svc.check_justimagine(true);
    }
    if !v.skills_loaded {
        v.skills_loaded = true;
        cx.svc.load_skill_repos();
    }
    v.skills_busy = cx.svc.state().skills.busy();
    // an update running in a tab: look again until the checkout moves
    if let Some((started, from)) = v.imagine_update.clone() {
        let moved = cx.svc.state().justimagine.installed.as_ref().is_some_and(|f| f.commit != from);
        if moved || started.elapsed() > IMAGINE_WATCH_FOR {
            v.imagine_update = None;
        } else if v.imagine_looked.is_none_or(|l| l.elapsed() >= IMAGINE_RECHECK) {
            v.imagine_looked = Some(Instant::now());
            cx.svc.refresh_justimagine();
        }
    }
    v.tools_busy = {
        let jt = &cx.svc.state().justtools;
        jt.job.is_some() || jt.paste_busy.is_some()
    };
    let u = cx.svc.state().updates.clone();
    v.update_busy = u.job.is_some() || u.checking;
    v.voice_busy = cx.svc.state().voice.capturing.is_some();
}

/// Option `j` of segmented setting `i`: select it and step until it's on that option (one step from a value on
/// the list; a value off the list steps onto it first).
fn pick(v: &mut SettingsView, i: usize, j: usize, cx: &mut Cx) {
    v.sel = i;
    for _ in 0..3 {
        let cur = option(v.row(), &cx.svc.settings());
        if cur == Some(j) {
            break;
        }
        v.step(cur.map_or(1, |c| j as isize - c as isize), cx);
    }
}

// ---------------------------------------------------------------------------------------------- the model

/// Which of the theme's colours a terminal-UI style names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tone {
    Text,
    Muted,
    Good,
    Inline,
    Shine,
    Danger,
    Accent,
    Other,
}

/// A colour and weight from the terminal UI's style for a value.
#[derive(Clone, Copy)]
struct Ink {
    color: Color,
    bold: bool,
    tone: Tone,
}

impl Ink {
    fn style(self, size: f32) -> Style {
        Style::new(size, if self.bold { weight::SEMIBOLD } else { weight::MEDIUM }, self.color)
    }

    /// A control's value: the terminal UI colours its values to set them apart (inline, shine, the accent); in a
    /// window the control does that, so they're the text colour. Muted (off, Claude's default) and status colours
    /// stay.
    fn value(self, t: &Tokens) -> Ink {
        match self.tone {
            Tone::Inline | Tone::Shine | Tone::Accent | Tone::Other => Ink { color: t.text, tone: Tone::Text, ..self },
            _ => self,
        }
    }

    /// A status beside a button (a version, "not installed"): plain values are the text colour, highlights
    /// (a release waiting, a job running) and status colours stay.
    fn status(self, t: &Tokens) -> Ink {
        match self.tone {
            Tone::Inline | Tone::Accent => Ink { color: t.text, tone: Tone::Text, ..self },
            _ => self,
        }
    }
}

/// The theme colour a terminal-UI style names, as the window's colour.
fn ink(st: TuiStyle, ui: &Ui) -> Ink {
    let (th, t) = (ui.theme, ui.t);
    let (color, tone) = match st.fg {
        None | Some(ratatui::style::Color::Reset) => (t.text, Tone::Text),
        Some(c) if c == th.muted => (t.muted, Tone::Muted),
        Some(c) if c == th.good => (t.good, Tone::Good),
        Some(c) if c == th.inline => (t.inline, Tone::Inline),
        Some(c) if c == th.shine => (t.shine, Tone::Shine),
        Some(c) if c == th.danger => (t.danger, Tone::Danger),
        Some(c) if c == th.accent => (t.accent, Tone::Accent),
        Some(c) => (kit::color(c, t.text, &t.ansi), Tone::Other),
    };
    Ink { color, bold: st.add_modifier.contains(Modifier::BOLD), tone }
}

/// A value that starts with a braille spinner frame: the rest of it.
fn spinning(text: &str) -> Option<&str> {
    let mut chars = text.chars();
    chars.next().filter(|c| ('\u{2800}'..='\u{28FF}').contains(c)).map(|_| chars.as_str().trim_start())
}

/// How a setting is changed.
enum Ctl {
    /// on / off; `live` false dims an on that does nothing yet
    Switch { on: bool, live: bool },
    /// a few choices side by side; `current` None when the value is off the list; `mark` the logo of whose
    /// choices they are
    Seg { options: Vec<String>, current: Option<usize>, ink: Ink, value: String, mark: Option<Mark> },
    /// ‹ value ›; `mark` the logo of the login it names; `press` a button after it doing what enter does
    Step { value: String, ink: Ink, mono: bool, mark: Option<Mark>, press: Option<&'static str> },
    /// a value enter acts on ("graphite ›", "open ›")
    Link { value: String, ink: Ink },
    /// what something is at (a version, "checking…"), and a button doing what enter does
    Status { value: String, ink: Ink, spin: bool, button: Option<(&'static str, widgets::Kind)> },
}

fn rain_label(r: RainMode) -> &'static str {
    match r {
        RainMode::Off => "off",
        RainMode::Everywhere => "everywhere",
        RainMode::Working => "working sessions",
    }
}

/// The option a segmented setting is on.
fn option(row: Row, st: &Settings) -> Option<usize> {
    match row {
        Row::Bro(BroOpt::Rain) => RAIN.iter().position(|r| *r == st.rain),
        Row::Bro(BroOpt::Material) => Material::ALL.iter().position(|m| *m == st.material),
        Row::Bro(BroOpt::TabOverflow) => TabOverflow::ALL.iter().position(|o| *o == st.tab_overflow),
        Row::Cave(CaveOpt::Mode) => cave_choices().iter().position(|c| *c == st.caveman.active()),
        Row::Voice(VoiceOpt::Mode) => Some(usize::from(!live_mode(&st.voice))),
        Row::Voice(VoiceOpt::DictationShortcut) => Some(dictation_shortcut_index(st.voice.dictation.shortcut)),
        Row::Watch(WatchOpt::Model) => crate::watchdog::MODEL_CHOICES.iter().position(|m| *m == st.watchdog.model),
        Row::Knob(k) => Some(st.claude_env.choice(&KNOBS[k]).0),
        Row::Slop(SlopOpt::Scope) => Some(usize::from(st.slop.anything_idle)),
        _ => None,
    }
}

/// What `r` goes back to, when it isn't there already (the tooltip).
fn resettable(row: Row, st: &Settings) -> Option<&'static str> {
    let w = &st.watchdog;
    let d = bro_core::config::WatchdogSettings::default();
    let changed = match row {
        Row::Preset => return (st.claude_env.preset_changes() > 0).then_some("reset to preset · r"),
        Row::Knob(k) => {
            let label = if team_knob(row) { "bro's default · r" } else { "reset to preset · r" };
            return (st.claude_env.choice(&KNOBS[k]).1 == Source::Override).then_some(label);
        }
        Row::Watch(WatchOpt::Prompt) => w.prompt.is_some(),
        Row::Watch(WatchOpt::Wake) => w.idle_secs != d.idle_secs,
        Row::Watch(WatchOpt::Reviewer) => w.reviewer != d.reviewer,
        Row::Watch(WatchOpt::Model) => w.model != d.model,
        Row::Watch(WatchOpt::Budget) => w.max_wakes != d.max_wakes,
        Row::Voice(VoiceOpt::Key) => st.voice.hotkey.is_some(),
        Row::Voice(VoiceOpt::Speaker) => st.voice.live_voice.is_some(),
        Row::Voice(VoiceOpt::Mode) => !live_mode(&st.voice),
        Row::Slop(o) => super::slop::changed(o, &st.slop),
        _ => false,
    };
    changed.then_some("bro's default · r")
}

/// The logo of the login a reviewer setting names (none for "auto", or a login bro doesn't know).
fn login_mark(id: &str, cx: &Cx) -> Option<Mark> {
    let st = cx.svc.state();
    let p = st.profiles.ready()?.iter().find(|p| p.id == id)?;
    let h = match () {
        _ if p.is_claude() => Harness::Claude,
        _ if p.is_codex() => Harness::Codex,
        _ => return None,
    };
    Some(brand::harness(h))
}

/// The button beside JustTools, JustImagine, Smart Paste, a watched repo, JustImagine's skills or bro's version: what
/// enter would do there (see `SettingsView::tool`, `imagine`, `skill` and `step`), None while it would do nothing or a look is under way.
fn button(v: &SettingsView, row: Row, cx: &Cx) -> Option<(&'static str, widgets::Kind)> {
    use widgets::Kind::{Primary, Secondary};
    let jt = cx.svc.state().justtools.clone();
    if row == Row::Mobile(MobileOpt::Disconnect) {
        return Some(("Disconnect all", Secondary));
    }
    if row == Row::Mobile(MobileOpt::Permissions) {
        let fw = cx.svc.state().firewall.clone();
        if fw.mac_asking { return None; }
        return match fw.mac {
            Some(p) if !(p.screen && p.accessibility) => Some(("Allow", Primary)),
            Some(_) => Some(("Check again", Secondary)),
            None => None,
        };
    }
    if row == Row::Mobile(MobileOpt::Firewall) {
        use bro_core::firewall::Readiness;
        let fw = cx.svc.state().firewall.clone();
        if fw.asking || fw.checking { return None; }
        return match fw.report.as_ref().map(|r| &r.readiness) {
            Some(Readiness::NeedsRules) => Some(("Allow", Primary)),
            Some(Readiness::Unknown(_) | Readiness::BlocksAll(_) | Readiness::Managed) => Some(("Check again", Secondary)),
            _ => None,
        };
    }
    match row {
        Row::Tool(ToolOpt::Install) => match () {
            _ if jt.job.is_some() || jt.checking || !jt.checked => None,
            _ if jt.installed.is_none() => Some(("Install", Primary)),
            _ if jt.update().is_some() => Some(("Update", Primary)),
            _ => Some((if jt.offline { "Try again" } else { "Check" }, Secondary)),
        },
        Row::Tool(ToolOpt::SmartPaste) => match () {
            _ if jt.paste_busy.is_some() || jt.checking || !jt.checked || jt.paste.is_some() => None,
            _ if jt.installed.is_none() => Some(("Install", Primary)),
            _ if jt.update().is_some() && jt.job.is_none() => Some(("Update", Primary)),
            _ => None,
        },
        Row::Tool(ToolOpt::Imagine) => {
            let ji = cx.svc.state().justimagine.clone();
            match &ji.installed {
                _ if ji.checking || !ji.checked || v.imagine_update.is_some() => None,
                None => Some(("Install", Primary)),
                Some(_) if ji.update().is_some() => Some(("Update", Primary)),
                Some(f) if f.url.is_some() => Some(("Open", Secondary)),
                Some(_) => Some((if ji.error.is_some() { "Try again" } else { "Check" }, Secondary)),
            }
        }
        Row::Skill(SkillOpt::Imagine) => match cx.svc.state().skills.imagine {
            Some(true) => Some(("Write again", Secondary)),
            Some(false) => Some(("Install", Primary)),
            None => None,
        },
        Row::Voice(VoiceOpt::ApiKey) => match cx.svc.state().voice.key_found {
            Some(false) => Some(("Check again", Primary)),
            _ => Some(("Check", Secondary)),
        },
        Row::Voice(VoiceOpt::LiveEnd) => Some(("Hang up", Secondary)),
        Row::Slop(SlopOpt::Now) => cx.svc.state().host.slop.as_ref().filter(|r| r.anything()).map(|_| ("Clean up", Primary)),
        Row::Slop(SlopOpt::Restart) => cx.svc.state().host.restarting.is_none().then_some(("Restart server", Primary)),
        Row::Host(HostOpt::Restart) => {
            let hs = cx.svc.state().host.clone();
            match () {
                _ if hs.restarting.is_some() => None,
                _ if hs.server.is_some() => Some(("Restart", Secondary)),
                _ => Some(("Start", Primary)),
            }
        }
        Row::Update(UpdOpt::Version) => {
            let u = cx.svc.state().updates.clone();
            match () {
                _ if u.job.is_some() || u.checking => None,
                _ if u.available().is_some() => Some(("Install", Primary)),
                _ => Some((if u.offline || u.error.is_some() { "Try again" } else { "Check" }, Secondary)),
            }
        }
        _ => None,
    }
}

/// The control for `it`, from its value as the terminal UI shows it.
fn control(v: &SettingsView, it: &Item, ui: &Ui, st: &Settings, cx: &Cx) -> Ctl {
    let t = ui.t;
    let text: String = it.value.iter().map(|s| s.content.as_ref()).collect();
    let first = it.value.first().map_or(Ink { color: t.text, bold: false, tone: Tone::Text }, |s| ink(s.style, ui));
    // "‹ value ›": the value in the middle
    let (value, vink) = match it.value.as_slice() {
        [_, mid, _] => (mid.content.to_string(), ink(mid.style, ui)),
        _ => (text.trim_end_matches(" ›").to_string(), first),
    };
    let switch = || Ctl::Switch { on: text.starts_with('●'), live: it.value.first().is_some_and(|s| s.style.fg == Some(cx.theme.good)) };
    let seg = |options: Vec<String>, mark: Option<Mark>| Ctl::Seg { options, current: option(it.row, st), ink: vink.value(t), value: value.clone(), mark };
    let step = |mark: Option<Mark>| Ctl::Step { value: value.clone(), ink: vink.value(t), mono: false, mark, press: None };
    match it.row {
        Row::Bro(BroOpt::Theme | BroOpt::CustomTheme | BroOpt::ThemeDemo | BroOpt::ImportTheme | BroOpt::ExportTheme) => Ctl::Link { value, ink: vink.value(t) },
        Row::Bro(BroOpt::Font) => Ctl::Step { value, ink: vink.value(t), mono: true, mark: None, press: None },
        Row::Watch(WatchOpt::Reviewer) => step(login_mark(&value, cx)),
        Row::Mobile(MobileOpt::Display) => step(None),
        Row::Mobile(MobileOpt::Pair) => Ctl::Link { value, ink: vink.value(t) },
        Row::Bro(BroOpt::Screensaver | BroOpt::Tint) | Row::Watch(WatchOpt::Wake | WatchOpt::Budget) | Row::Preset => step(None),
        Row::Voice(VoiceOpt::Speaker | VoiceOpt::LiveVoice | VoiceOpt::LiveAnnounce) => step(None),
        Row::Voice(VoiceOpt::Key) if spinning(&value).is_none() => {
            Ctl::Step { value: value.clone(), ink: vink.value(t), mono: false, mark: None, press: bro_voice::Voice::can_capture_hotkey().then_some("Set key") }
        }
        Row::Voice(VoiceOpt::Mode) => seg(VOICE_REPLIES.map(str::to_owned).to_vec(), None),
        Row::Voice(VoiceOpt::LiveTalk) if text.ends_with(" ›") => Ctl::Link { value, ink: vink.value(t) },
        Row::Voice(VoiceOpt::DictationShortcut) => seg(DICTATION_SHORTCUTS.iter().map(|(_, label)| (*label).into()).collect(), None),
        Row::Bro(BroOpt::Material) => seg(Material::ALL.iter().map(|m| m.id().to_string()).collect(), None),
        Row::Bro(BroOpt::Rain) => seg(RAIN.iter().map(|r| rain_label(*r).to_string()).collect(), None),
        Row::Slop(SlopOpt::Scope) => seg(vec!["renders & tests".into(), "anything idle".into()], None),
        Row::Slop(SlopOpt::Wait) => step(None),
        Row::Bro(BroOpt::TabOverflow) => seg(TabOverflow::ALL.iter().map(|o| o.id().to_string()).collect(), None),
        Row::Cave(CaveOpt::Mode) => seg(cave_choices().iter().map(|c| c.map_or("off", |l| l.id()).to_string()).collect(), None),
        // Claude's models: Claude's logo beside them
        Row::Watch(WatchOpt::Model) => seg(crate::watchdog::MODEL_CHOICES.iter().map(|m| m.to_string()).collect(), Some(brand::harness(Harness::Claude))),
        // agent teams: a switch, as the terminal UI draws it
        Row::Knob(k) if matches!(KNOBS[k].id, bro_core::claude_env::AGENT_TEAMS | bro_core::agent_summaries::KNOB) => switch(),
        Row::Knob(k) => seg(KNOBS[k].options.iter().map(|o| o.label.to_string()).collect(), None),
        Row::Quips | Row::Watch(WatchOpt::Prompt) | Row::Tool(ToolOpt::QuickInstall | ToolOpt::Sounds | ToolOpt::PeonPing) | Row::Skill(SkillOpt::Manage) => Ctl::Link { value, ink: vink.value(t) },
        Row::Tool(ToolOpt::SoundsOn) => Ctl::Switch { on: text.starts_with('●'), live: true },
        _ if text.starts_with('●') || text.starts_with('○') => switch(),
        row => {
            let (value, spin) = match spinning(&value) {
                Some(rest) => (rest.to_string(), true),
                None => (value, false),
            };
            Ctl::Status { value, ink: vink.status(t), spin, button: button(v, row, cx) }
        }
    }
}

/// A line under a setting: text, or a job's progress (one segment per step).
enum Note {
    Text(TextBox),
    Source(TextBox),
    Progress { at: usize, of: usize, text: TextBox },
    /// a status line, then the setting's link (Remote desktop: "Bro RMM 0.1.0 · ready  ↻ Check for updates")
    Link { text: Option<TextBox>, link: TextBox },
}

impl Note {
    fn h(&self) -> f32 {
        match self {
            Note::Text(b) => b.h,
            Note::Source(b) => b.h.max(24.0),
            Note::Progress { text, .. } => text.h + 8.0 + 6.0,
            Note::Link { text, link } => text.as_ref().map_or(link.h, |b| b.h.max(link.h)),
        }
    }
}

/// The terminal UI's progress note ("━━━━━━━━────  2 of 5 · what · 3s"): steps done, steps in all, the words.
fn progress_of<'a>(n: &'a [Span<'static>]) -> Option<(usize, usize, &'a str)> {
    let [done, rest, what] = n else { return None };
    let bar = |s: &Span, c: char| s.content.chars().all(|x| x == c).then(|| s.content.chars().count() / 4);
    let at = bar(done, '━')?;
    let left = bar(rest, '─')?;
    (at + left > 0).then(|| (at, at + left, what.content.trim()))
}

/// One setting, laid out.
struct Laid {
    /// its index in `rows()`
    i: usize,
    /// top and height on the page
    y: f32,
    h: f32,
    label: TextBox,
    /// beside the name ("changed", "+ 2 changes"), quiet text
    tag: Option<TextBox>,
    help: Option<TextBox>,
    notes: Vec<Note>,
    ctl: Ctl,
    ctl_w: f32,
    /// ↺'s tooltip, when it has somewhere to go back to
    reset: Option<&'static str>,
    /// the name and help together (the control sits centred beside them)
    text_h: f32,
    stacked: bool,
    progress: bool,
}

enum Piece {
    /// a heading inside a section
    Sub { y: f32, text: String },
    /// settings that sit together, a card each
    Group { y: f32, h: f32, items: Vec<Laid> },
    /// lines of code-like values (the Claude launch preview)
    Well { y: f32, h: f32, lines: Vec<TextBox> },
    Caption { y: f32, b: TextBox },
    /// numbers side by side, a tile each (or stacked, when narrow): (x, y, w) on the page, value, label
    Stats { y: f32, h: f32, tiles: Vec<(f32, f32, f32, TextBox, TextBox)> },
    /// read-only rows in one panel
    List { y: f32, h: f32, rows: Vec<ListRow> },
    /// the connected phones and browsers, one panel
    Devices { y: f32, h: f32, rows: Vec<DeviceLaid> },
}

/// A connected device, laid out: its top and height in the panel, its mark, words and what it's doing.
struct DeviceLaid {
    y: f32,
    h: f32,
    glyph: &'static str,
    /// the mark's tile and the mark
    tint: Color,
    mark: Color,
    /// connected now (a green dot on the tile)
    live: bool,
    name: TextBox,
    detail: TextBox,
    since: Option<TextBox>,
    /// "Controlling desktop" and its colour
    status: Option<(String, Color)>,
}

/// A read-only row, laid out: its top and height in the panel, and its words.
struct ListRow {
    y: f32,
    h: f32,
    title: TextBox,
    detail: TextBox,
    value: TextBox,
    note: Option<TextBox>,
}

/// A link after a note: the room before it, and its ↻ with its gap.
const LINK_GAP: f32 = 14.0;
const LINK_ICON: f32 = 18.0;
/// A connected device's icon tile, and the room after it.
const DEVICE_TILE: f32 = 36.0;
const DEVICE_GAP: f32 = 14.0;
/// A device's desktop pill.
const PILL_H: f32 = 20.0;

/// Inside a stat tile and a list row.
const TILE_PAD: f32 = 16.0;
const TILE_GAP: f32 = 8.0;
const ROW_PAD_Y: f32 = 12.0;

struct Page {
    title: TextBox,
    /// "3 of 7" when the list down the left isn't shown
    count: Option<TextBox>,
    blurb: TextBox,
    pieces: Vec<Piece>,
    /// every setting's (row, top, height) on the page, in order
    items: Vec<(usize, f32, f32)>,
    h: f32,
}

#[allow(clippy::too_many_arguments)]
fn lay_out(v: &SettingsView, ui: &mut Ui, s: Section, si: usize, w: f32, wide: bool, all: &[Row], st: &Settings, cx: &Cx) -> Page {
    let t = ui.t;
    let title = ui.line(s.label(), Style::new(TITLE, weight::SEMIBOLD, t.text), None);
    let count = (!wide).then(|| ui.line(&format!("{} of {}", si + 1, SECTIONS.len()), Style::new(size::SMALL, weight::MEDIUM, t.muted), None));
    let blurb = ui.para(s.blurb(), Style::new(size::BODY, weight::REGULAR, t.muted), w, LINES);
    let mut y = TOP + title.h + 4.0 + blurb.h + 22.0;
    let mut pieces = vec![];
    let mut group: Option<(f32, Vec<Laid>)> = None;
    let mut text: Vec<Vec<Span<'static>>> = vec![];

    fn close(group: &mut Option<(f32, Vec<Laid>)>, pieces: &mut Vec<Piece>, y: f32) {
        if let Some((gy, items)) = group.take() {
            pieces.push(Piece::Group { y: gy, h: y - gy, items });
        }
    }
    // a run of lines: paragraphs between the blank ones; code-like ones (all in the value colour) in a box
    let flush = |text: &mut Vec<Vec<Span<'static>>>, pieces: &mut Vec<Piece>, y: &mut f32, ui: &mut Ui| {
        let lines = std::mem::take(text);
        // words under tiles or a list sit apart from them
        if lines.iter().any(|l| !l.is_empty()) && matches!(pieces.last(), Some(Piece::List { .. } | Piece::Stats { .. })) {
            *y += 14.0;
        }
        let mut first = true;
        for para in lines.split(|l| l.is_empty()).filter(|p| !p.is_empty()) {
            *y += if first { 0.0 } else { 12.0 };
            first = false;
            let code = para.iter().all(|l| l.iter().all(|s| s.style.fg == Some(cx.theme.inline)));
            if code {
                let mut out = vec![];
                let mut h = 24.0;
                for l in para {
                    let line: String = l.iter().map(|s| s.content.as_ref()).collect();
                    let b = ui.para(&line, Style::mono(size::SMALL, ui.t.text.mix(ui.t.muted, 0.2)), w - 32.0, LINES);
                    h += b.h + 3.0;
                    out.push(b);
                }
                pieces.push(Piece::Well { y: *y, h: h - 3.0, lines: out });
                *y += h - 3.0;
            } else {
                for l in para {
                    let spans: Vec<(String, Style)> = l
                        .iter()
                        .map(|s| {
                            let k = ink(s.style, ui);
                            (s.content.to_string(), Style::new(size::SMALL, if k.bold { weight::SEMIBOLD } else { weight::REGULAR }, k.color))
                        })
                        .collect();
                    let b = ui.rich(&spans, size::SMALL, Some(w - 8.0), true, LINES);
                    let h = b.h;
                    pieces.push(Piece::Caption { y: *y, b });
                    *y += h + 2.0;
                }
            }
        }
    };

    for b in v.blocks(s, cx) {
        match b {
            Block::Item(it) => {
                flush(&mut text, &mut pieces, &mut y, ui);
                if group.is_none() {
                    if !pieces.is_empty() && !matches!(pieces.last(), Some(Piece::Sub { .. })) {
                        y += 20.0;
                    }
                    group = Some((y, vec![]));
                } else {
                    y += CARD_GAP;
                }
                let l = lay_item(v, ui, it, w, y, all, st, cx);
                y += l.h;
                if let Some((_, items)) = &mut group {
                    items.push(l);
                }
            }
            Block::Sub(head) => {
                close(&mut group, &mut pieces, y);
                flush(&mut text, &mut pieces, &mut y, ui);
                y += SUB_ABOVE;
                pieces.push(Piece::Sub { y, text: sentence(&head) });
                y += SUB_H + SUB_BELOW;
            }
            Block::Text(spans) => {
                close(&mut group, &mut pieces, y);
                text.push(spans);
            }
            Block::Stats(stats) => {
                close(&mut group, &mut pieces, y);
                flush(&mut text, &mut pieces, &mut y, ui);
                y += if pieces.is_empty() || matches!(pieces.last(), Some(Piece::Sub { .. })) { 0.0 } else { 20.0 };
                let n = stats.len().max(1) as f32;
                // a third of the page at most: one tile alone doesn't stretch across it
                let across = ((w - TILE_GAP * (n - 1.0)) / n).min((w - 2.0 * TILE_GAP) / 3.0);
                // too narrow side by side: one under the other
                let stacked = across < 170.0;
                let tw = if stacked { w } else { across };
                let boxes: Vec<(TextBox, TextBox)> = stats
                    .iter()
                    .map(|s| {
                        let k = ink(s.value.style, ui);
                        let value = ui.line(&s.value.content, Style::new(size::DISPLAY, weight::SEMIBOLD, k.color), Some(tw - 2.0 * TILE_PAD));
                        let label = ui.para(&s.label, Style::new(size::SMALL, weight::REGULAR, t.muted), tw - 2.0 * TILE_PAD, LINES);
                        (value, label)
                    })
                    .collect();
                let tile_h = boxes.iter().map(|(v, l)| TILE_PAD + v.h + 2.0 + l.h + TILE_PAD).fold(0.0, f32::max);
                let top = y;
                let mut tiles = vec![];
                for (i, (value, label)) in boxes.into_iter().enumerate() {
                    let (tx, ty) = if stacked { (0.0, top + i as f32 * (tile_h + TILE_GAP)) } else { (i as f32 * (across + TILE_GAP), top) };
                    tiles.push((tx, ty, tw, value, label));
                }
                let h = if stacked { n * tile_h + (n - 1.0) * TILE_GAP } else { tile_h };
                pieces.push(Piece::Stats { y: top, h, tiles });
                y += h;
            }
            Block::Devices(list) => {
                close(&mut group, &mut pieces, y);
                flush(&mut text, &mut pieces, &mut y, ui);
                y += if pieces.is_empty() || matches!(pieces.last(), Some(Piece::Sub { .. })) { 0.0 } else { 20.0 };
                let inner = w - 2.0 * PAD_X;
                let mut ry = 0.0;
                let mut out = vec![];
                for d in list {
                    let status = d.status.as_ref().map(|s| (s.content.to_string(), ink(s.style, ui).color));
                    let pill_w = status.as_ref().map_or(0.0, |(s, _)| widgets::pill_width(ui, s));
                    let since = (!d.since.is_empty()).then(|| ui.line(&d.since, Style::new(size::SMALL, weight::REGULAR, t.muted), None));
                    let right = pill_w.max(since.as_ref().map_or(0.0, |b| b.w));
                    let text_w = (inner - DEVICE_TILE - DEVICE_GAP - right - GAP).max(120.0);
                    let name = ui.line(&d.name, Style::new(size::TITLE, weight::MEDIUM, if d.quiet { t.muted } else { t.text }), Some(text_w));
                    let detail = ui.para(&d.detail, Style::new(size::SMALL, weight::REGULAR, t.muted), text_w, Some(2));
                    let h = ROW_PAD_Y + (name.h + 2.0 + detail.h).max(DEVICE_TILE) + ROW_PAD_Y;
                    // one flat colour each: bro's app in the accent, a browser in the text's, the stand-in quiet
                    let (tint, mark) = match () {
                        _ if d.quiet => (t.text.with_alpha(0.05), t.muted),
                        _ if d.app => (t.accent.with_alpha(0.15), t.accent),
                        _ => (t.text.with_alpha(0.07), t.text),
                    };
                    out.push(DeviceLaid { y: ry, h, glyph: device_glyph(d.form), tint, mark, live: !d.quiet, name, detail, since, status });
                    ry += h;
                }
                pieces.push(Piece::Devices { y, h: ry, rows: out });
                y += ry;
            }
            Block::Rows(list) => {
                close(&mut group, &mut pieces, y);
                flush(&mut text, &mut pieces, &mut y, ui);
                y += if pieces.is_empty() || matches!(pieces.last(), Some(Piece::Sub { .. })) { 0.0 } else { 20.0 };
                let inner = w - 2.0 * PAD_X;
                let mut ry = 0.0;
                let mut out = vec![];
                for r in list {
                    let vk = ink(r.value.style, ui);
                    let value = ui.line(&r.value.content, Style::new(size::BODY, if vk.bold { weight::SEMIBOLD } else { weight::MEDIUM }, vk.color), None);
                    let note = (!r.note.content.is_empty()).then(|| {
                        let nk = ink(r.note.style, ui);
                        ui.line(&r.note.content, Style::new(size::SMALL, weight::MEDIUM, nk.color), None)
                    });
                    let right = value.w.max(note.as_ref().map_or(0.0, |n| n.w));
                    let text_w = (inner - right - GAP).max(140.0);
                    let title = ui.line(&r.title, Style::new(size::TITLE, weight::REGULAR, t.text), Some(text_w));
                    let detail = ui.para(&r.detail, Style::new(size::SMALL, weight::REGULAR, t.muted), text_w, LINES);
                    let h = ROW_PAD_Y + (title.h + 2.0 + detail.h).max(value.h + note.as_ref().map_or(0.0, |n| 2.0 + n.h)) + ROW_PAD_Y;
                    out.push(ListRow { y: ry, h, title, detail, value, note });
                    ry += h;
                }
                pieces.push(Piece::List { y, h: ry, rows: out });
                y += ry;
            }
        }
    }
    close(&mut group, &mut pieces, y);
    flush(&mut text, &mut pieces, &mut y, ui);
    let items = pieces
        .iter()
        .flat_map(|p| match p {
            Piece::Group { items, .. } => items.iter().map(|l| (l.i, l.y, l.h)).collect(),
            _ => vec![],
        })
        .collect();
    Page { title, count, blurb, pieces, items, h: y + 28.0 }
}

#[allow(clippy::too_many_arguments)]
fn lay_item(v: &SettingsView, ui: &mut Ui, it: Item, w: f32, y: f32, all: &[Row], st: &Settings, cx: &Cx) -> Laid {
    let t = ui.t;
    let i = all.iter().position(|r| *r == it.row).unwrap_or(0);
    let mut ctl = control(v, &it, ui, st, cx);
    let mut ctl_w = ctl_width(ui, &ctl);
    let reset = resettable(it.row, st);
    let inner = w - 2.0 * PAD_X;
    let font = it.row == Row::Bro(BroOpt::Font);
    // too narrow for the choices side by side: ‹ value › instead
    if let Ctl::Seg { value, ink, mark, .. } = &ctl
        && inner - ctl_w - GAP < 200.0
    {
        ctl = Ctl::Step { value: value.clone(), ink: *ink, mono: false, mark: *mark, press: None };
        ctl_w = ctl_width(ui, &ctl);
    }
    // Keep space for reset even on the default font, so changing the font
    // cannot rewrap the help or move the arrows vertically.
    let reset_w = if reset.is_some() || font { 36.0 } else { 0.0 };
    if font {
        ctl_w = FONT_CTL_W.min((inner - GAP - reset_w - 140.0).max(80.0));
    }
    let stacked = matches!(it.row, Row::Voice(_)) && inner - ctl_w - GAP - reset_w < 180.0;
    if stacked { ctl_w = ctl_w.min((inner - reset_w).max(40.0)); }
    let text_w = if stacked { inner } else { (inner - ctl_w - GAP - reset_w).max(140.0) };
    let tag = it.tag.as_ref().map(|s| {
        let k = ink(s.style, ui);
        // the terminal UI's inline (a count of changes) is a quiet note here; shine (changed) stays a highlight
        let c = if k.tone == Tone::Inline { t.muted } else { k.color };
        ui.line(s.content.trim(), Style::new(size::SMALL, weight::MEDIUM, c), None)
    });
    let tag_w = tag.as_ref().map_or(0.0, |b| b.w + 10.0);
    let label = ui.line(&it.label, Style::new(size::TITLE, weight::REGULAR, t.text), Some((text_w - tag_w).max(40.0)));
    let help = (!it.help.is_empty()).then(|| ui.para(&it.help, Style::new(size::SMALL, weight::REGULAR, t.muted), text_w, LINES));
    let mut help_h = help.as_ref().map_or(0.0, |h| h.h);
    if font {
        // Font descriptions vary in length. Reserve their largest height in
        // this layout so repeated clicks keep hitting the same arrow.
        for f in crate::fonts::FONTS {
            let text = format!("{} · ←/→ to try another", f.blurb);
            help_h = help_h.max(ui.para(&text, Style::new(size::SMALL, weight::REGULAR, t.muted), text_w, LINES).h);
        }
        help_h = help_h.max(ui.para(BroOpt::Font.help(), Style::new(size::SMALL, weight::REGULAR, t.muted), text_w, LINES).h);
    }
    let text_h = label.h + if help_h > 0.0 { 1.0 + help_h } else { 0.0 };
    let mut notes = vec![];
    let mut progress = false;
    // the link rides on the first note's line (or makes one of its own)
    let mut link = it.link.as_deref().map(|l| ui.line(l, Style::new(size::SMALL, weight::SEMIBOLD, t.accent), None));
    for n in &it.notes {
        if let Some((at, of, what)) = progress_of(n) {
            progress = true;
            let b = ui.line(what, Style::new(size::SMALL, weight::MEDIUM, t.muted), Some(inner - 20.0));
            notes.push(Note::Progress { at, of, text: b });
        } else {
            let spans: Vec<(String, Style)> = n
                .iter()
                .map(|s| {
                    let k = ink(s.style, ui);
                    (s.content.to_string(), Style::new(size::SMALL, if k.bold { weight::SEMIBOLD } else { weight::REGULAR }, k.color))
                })
                .collect();
            let room = link.as_ref().map_or(inner, |l| inner - l.w - LINK_GAP - LINK_ICON);
            let b = ui.rich(&spans, size::SMALL, Some(room.max(40.0)), true, LINES);
            match link.take() {
                Some(l) => notes.push(Note::Link { text: Some(b), link: l }),
                None => notes.push(Note::Text(b)),
            }
        }
    }
    if let Some(l) = link {
        notes.insert(0, Note::Link { text: None, link: l });
    }
    if let Some((credit, _)) = source_link(it.row) {
        notes.push(Note::Source(ui.para(credit, Style::new(size::SMALL, weight::REGULAR, t.muted), (inner - 20.0).max(40.0), LINES)));
    }
    let notes_h: f32 = notes.iter().map(|n| 8.0 + n.h()).sum();
    let body = if stacked { text_h + 12.0 + CTRL_H } else { text_h.max(CTRL_H) };
    let h = PAD_Y + body + notes_h + PAD_Y;
    Laid { i, y, h, label, tag, help, notes, ctl, ctl_w, reset, text_h, stacked, progress }
}

// ---------------------------------------------------------------------------------------------- drawing

/// The sections, each with what it's at; at the bottom, the Just Superhuman account (Sign in / Sign out) and,
/// above it, where the settings are kept.
fn nav(v: &SettingsView, ui: &mut Ui, r: Rect, current: usize, cx: &Cx) {
    let t = ui.t;
    let id = cx.id;
    ui.hit_with(r, Action::View(id, NAV_BG), Cursor::Default);
    widgets::section(ui, Rect::new(r.x + 14.0, r.y + TOP, r.w - 28.0, 18.0), "Settings");
    let mut y = r.y + TOP + 28.0;
    // the account, whole when it fits under every section, else as one row
    let (fx, fw) = (r.x + 10.0, r.w - 24.0);
    let list_end = y + SECTIONS.len() as f32 * NAV_PITCH;
    let whole = account::height(ui, fw, false, cx);
    let compact = r.bottom() - 14.0 - whole - 16.0 < list_end;
    let fh = if compact { account::height(ui, fw, true, cx) } else { whole };
    let foot = Rect::new(fx, r.bottom() - 14.0 - fh, fw, fh);
    account::draw(ui, foot, id, compact, cx);
    let rule = foot.y - 14.0;
    ui.hline(r.x + 14.0, rule, r.w - 28.0, t.hairline);
    for (n, s) in SECTIONS.into_iter().enumerate() {
        let row = Rect::new(r.x + 4.0, y, r.w - 12.0, NAV_ROW);
        if row.bottom() > rule - 4.0 {
            break;
        }
        let on = n == current;
        let hot = widgets::row(ui, row, ("settings-nav", id, n), on, Action::View(id, NAV + n));
        // icons stand alone, in the text's colour (a touch quieter until hovered or chosen)
        let mark = if on { t.text } else { t.text.mix(t.muted, 0.3 * (1.0 - hot)) };
        let ir = Rect::new(row.x + 10.0, row.y, 20.0, row.h);
        match s {
            Section::Claude => ui.mark(brand::harness(Harness::Claude), ir, 15.0, Some(mark)),
            _ => ui.icon(ir, glyph(s), 16.0, mark),
        }
        let lb = ui.line(s.label(), Style::new(size::BODY, if on { weight::SEMIBOLD } else { weight::REGULAR }, t.text), None);
        let lx = row.x + 40.0;
        ui.draw(&lb, Point::new(lx, row.y + (row.h - lb.h) / 2.0));
        // what it's at
        let sum = v.summary(s, cx);
        let k = ink(sum.style, ui);
        let right = row.right() - 12.0;
        if spinning(&sum.content).is_some() {
            ui.spinner(Point::new(right - 6.0, row.y + row.h / 2.0), 5.0, 2.2, k.color);
        } else if !sum.content.is_empty() {
            let room = right - (lx + lb.w + 8.0);
            if room > 24.0 {
                // quiet unless it's news: a value off the preset in the text colour, an update in its highlight
                let c = match k.tone {
                    Tone::Inline | Tone::Accent | Tone::Other => t.text,
                    _ => k.color,
                };
                let st = Style::new(size::SMALL, if k.bold { weight::SEMIBOLD } else { weight::REGULAR }, c);
                let b = ui.line(&sum.content, st, Some(room));
                ui.draw(&b, Point::new(right - b.w, row.y + (row.h - b.h) / 2.0));
            }
        }
        y += NAV_PITCH;
    }
    if rule - 34.0 > y + 8.0 {
        let spans = [("saved to ".to_string(), Style::new(size::SMALL, weight::REGULAR, t.faint)), ("~/.bro/v2.toml".to_string(), Style::mono(size::SMALL, t.faint))];
        let b = ui.rich(&spans, size::SMALL, None, false, None);
        ui.draw(&b, Point::new(r.x + 14.0, rule - 12.0 - b.h));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_page(v: &SettingsView, ui: &mut Ui, p: &Page, x: f32, w: f32, top: f32, view: Rect, focused: bool, id: PaneId) {
    let t = ui.t;
    // the title and what the section is for (no icon: Windows' Settings pages lead with their name)
    let ty = top + TOP;
    ui.draw(&p.title, Point::new(x, ty));
    if let Some(c) = &p.count {
        ui.draw(c, Point::new(x + p.title.w + 12.0, ty + (p.title.h - c.h) / 2.0 + 2.0));
    }
    ui.draw(&p.blurb, Point::new(x, ty + p.title.h + 4.0));

    let card = card_fill(t);
    for piece in &p.pieces {
        match piece {
            Piece::Sub { y, text } => widgets::section(ui, Rect::new(x + 1.0, top + y, w - 1.0, SUB_H), text),
            Piece::Group { y, h, items } => {
                if top + y + h < view.y || top + y > view.bottom() {
                    continue;
                }
                let shared = items.len() > 1 && items.first().is_some_and(|it| matches!(rows()[it.i], Row::Voice(_) | Row::Mobile(_)));
                if shared { ui.glass_panel(Rect::new(x, top + y, w, *h), radius::CONTROL, card, t.hairline); }
                for (index, it) in items.iter().enumerate() {
                    let r = Rect::new(x, top + it.y, w, it.h);
                    if shared && index > 0 { ui.fill(Rect::new(x + PAD_X, r.y - CARD_GAP / 2.0, w - 2.0 * PAD_X, 1.0), t.hairline); }
                    if r.bottom() < view.y || r.y > view.bottom() {
                        continue;
                    }
                    item(ui, it, r, it.i == v.sel, focused, id, card, shared);
                }
            }
            Piece::Well { y, h, lines } => {
                // read-only: a sunken box in the terminal font
                let r = Rect::new(x, top + y, w, *h);
                ui.glass_panel(r, radius::CONTROL, t.sunken, t.hairline);
                let mut ly = r.y + 12.0;
                for b in lines {
                    ui.draw(b, Point::new(r.x + 16.0, ly));
                    ly += b.h + 3.0;
                }
            }
            Piece::Caption { y, b } => ui.draw(b, Point::new(x + 1.0, top + y)),
            Piece::Stats { y, h, tiles } => {
                if top + y + h < view.y || top + y > view.bottom() {
                    continue;
                }
                for (tx, ty, tw, value, label) in tiles {
                    let r = Rect::new(x + tx, top + ty, *tw, value.h + label.h + 2.0 + 2.0 * TILE_PAD);
                    ui.glass_panel(r, radius::CONTROL, card, t.hairline);
                    ui.draw(value, Point::new(r.x + TILE_PAD, r.y + TILE_PAD));
                    ui.draw(label, Point::new(r.x + TILE_PAD, r.y + TILE_PAD + value.h + 2.0));
                }
            }
            Piece::Devices { y, h, rows } => {
                if top + y + h < view.y || top + y > view.bottom() {
                    continue;
                }
                let panel = Rect::new(x, top + y, w, *h);
                ui.glass_panel(panel, radius::CONTROL, card, t.hairline);
                let text_x = x + PAD_X + DEVICE_TILE + DEVICE_GAP;
                for (i, d) in rows.iter().enumerate() {
                    let ry = panel.y + d.y;
                    // the line between two devices starts under their words, as a list's does
                    if i > 0 {
                        ui.fill(Rect::new(text_x, ry, x + w - PAD_X - text_x, 1.0), t.hairline);
                    }
                    let tile = Rect::new(x + PAD_X, ry + (d.h - DEVICE_TILE) / 2.0, DEVICE_TILE, DEVICE_TILE);
                    ui.round(tile, 10.0, d.tint);
                    ui.icon(tile, d.glyph, 19.0, d.mark);
                    if d.live {
                        let dot = Point::new(tile.right() - 3.0, tile.bottom() - 3.0);
                        ui.circle(dot, 5.5, card);
                        ui.circle(dot, 3.75, t.good);
                    }
                    let stack = d.name.h + 2.0 + d.detail.h;
                    let ty = ry + (d.h - stack) / 2.0;
                    ui.draw(&d.name, Point::new(text_x, ty));
                    ui.draw(&d.detail, Point::new(text_x, ty + d.name.h + 2.0));
                    let right = x + w - PAD_X;
                    let both = d.status.is_some() && d.since.is_some();
                    let rstack = d.status.as_ref().map_or(0.0, |_| PILL_H) + d.since.as_ref().map_or(0.0, |b| b.h) + if both { 4.0 } else { 0.0 };
                    let mut vy = ry + (d.h - rstack) / 2.0;
                    if let Some((text, color)) = &d.status {
                        let pw = widgets::pill_width(ui, text);
                        widgets::pill(ui, Point::new(right - pw, vy), PILL_H, text, *color, color.with_alpha(0.14));
                        vy += PILL_H + 4.0;
                    }
                    if let Some(b) = &d.since {
                        ui.draw(b, Point::new(right - b.w, vy));
                    }
                }
            }
            Piece::List { y, h, rows } => {
                if top + y + h < view.y || top + y > view.bottom() {
                    continue;
                }
                let panel = Rect::new(x, top + y, w, *h);
                ui.glass_panel(panel, radius::CONTROL, card, t.hairline);
                for (i, r) in rows.iter().enumerate() {
                    let ry = panel.y + r.y;
                    if i > 0 {
                        ui.fill(Rect::new(x + PAD_X, ry, w - 2.0 * PAD_X, 1.0), t.hairline);
                    }
                    let tx = x + PAD_X;
                    ui.draw(&r.title, Point::new(tx, ry + ROW_PAD_Y));
                    ui.draw(&r.detail, Point::new(tx, ry + ROW_PAD_Y + r.title.h + 2.0));
                    let right = x + w - PAD_X;
                    let stack = r.value.h + r.note.as_ref().map_or(0.0, |n| 2.0 + n.h);
                    let vy = ry + (r.h - stack) / 2.0;
                    ui.draw(&r.value, Point::new(right - r.value.w, vy));
                    if let Some(n) = &r.note {
                        ui.draw(n, Point::new(right - n.w, vy + r.value.h + 2.0));
                    }
                }
            }
        }
    }
}

/// One setting as a card: its name and tag, help and notes on the left, its control on the right. `card`: the
/// card's fill.
#[allow(clippy::too_many_arguments)]
fn item(ui: &mut Ui, it: &Laid, r: Rect, selected: bool, focused: bool, id: PaneId, card: Color, shared: bool) {
    let t = ui.t;
    let hot = ui.hover_amount(("settings-row", id, it.i), r);
    // the keyboard's place: the selection's fill (lighter than a list row's: it covers a whole card), outlined
    // while the view has the keys
    let fill = if selected { t.selected.fade(0.65).over(card) } else { t.hover.fade(0.8 * hot).over(card) };
    let edge = if selected && focused { t.accent.with_alpha(0.8) } else { t.hairline };
    if !shared || selected || hot > 0.01 { ui.glass_panel(r, radius::CONTROL, fill, if shared && !selected { Color::TRANSPARENT } else { edge }); }
    ui.hit_with(r, Action::View(id, ROW + it.i), Cursor::Default);

    let x = r.x + PAD_X;
    let body = if it.stacked { it.text_h + 12.0 + CTRL_H } else { it.text_h.max(CTRL_H) };
    let ty = r.y + PAD_Y + if it.stacked { 0.0 } else { (body - it.text_h) / 2.0 };
    ui.draw(&it.label, Point::new(x, ty));
    if let Some(tag) = &it.tag {
        ui.draw(tag, Point::new(x + it.label.w + 10.0, ty + (it.label.h - tag.h) / 2.0 + 0.5));
    }
    if let Some(h) = &it.help {
        ui.draw(h, Point::new(x, ty + it.label.h + 1.0));
    }

    let cy = r.y + PAD_Y + if it.stacked { it.text_h + 12.0 } else { (body - CTRL_H) / 2.0 };
    let cr = Rect::new(r.right() - PAD_X - it.ctl_w, cy, it.ctl_w, CTRL_H);
    ctl(ui, cr, &it.ctl, it.i, id, it.progress);
    if let Some(tip) = it.reset {
        let b = Rect::new(cr.x - 36.0, cy + 2.0, 28.0, 28.0);
        if widgets::icon_button(ui, b, RESTORE, t.muted, Action::View(id, RESET + it.i)) {
            widgets::tooltip(ui, b, tip);
        }
    }

    let mut ny = r.y + PAD_Y + body;
    for n in &it.notes {
        ny += 8.0;
        match n {
            Note::Text(b) => ui.draw(b, Point::new(x, ny)),
            Note::Source(b) => {
                let r = Rect::new(x, ny, (b.w + 20.0).min(r.w - 2.0 * PAD_X), n.h());
                let hot = ui.hover_amount(("settings-source", id, it.i), r);
                let by = ny + (r.h - b.h) / 2.0;
                ui.draw(b, Point::new(x, by));
                ui.icon(Rect::new(x + b.w + 4.0, by, 14.0, b.h), "\u{F03CC}", size::SMALL, t.muted.mix(t.accent, hot));
                if hot > 0.0 {
                    ui.hline(x, by + b.h, b.w, t.accent.fade(hot));
                    if let Some((_, url)) = source_link(rows()[it.i]) {
                        widgets::tooltip(ui, r, url);
                    }
                }
                ui.hit_with(r, Action::View(id, SOURCE + it.i), Cursor::Pointer);
            }
            Note::Link { text, link } => {
                let mut lx = x;
                if let Some(b) = text {
                    ui.draw(b, Point::new(x, ny));
                    lx += b.w + LINK_GAP;
                }
                let lr = Rect::new(lx - 4.0, ny - 3.0, LINK_ICON + link.w + 8.0, link.h + 6.0);
                let hot = ui.hover_amount(("settings-note-link", id, it.i), lr);
                let c = t.accent.mix(t.text, 0.3 * hot);
                ui.icon(Rect::new(lx, ny, LINK_ICON - 4.0, link.h), REFRESH, size::SMALL, c);
                ui.draw_color(link, Point::new(lx + LINK_ICON, ny), c);
                if hot > 0.0 {
                    ui.hline(lx + LINK_ICON, ny + link.h, link.w, c.fade(hot));
                }
                ui.hit_with(lr, Action::View(id, LINK + it.i), Cursor::Pointer);
            }
            Note::Progress { at, of, text } => {
                ui.spinner(Point::new(x + 5.0, ny + text.h / 2.0), 4.5, 2.2, t.accent);
                ui.draw(text, Point::new(x + 16.0, ny));
                // one segment per step, as the terminal UI's ━━━━────
                let mw = (r.w - 2.0 * PAD_X).min(360.0);
                let n = (*of).max(1);
                widgets::segments(ui, Rect::new(x, ny + text.h + 8.0, mw, 6.0), *at as f32 / n as f32, n, t.accent);
            }
        }
        ny += n.h();
    }
}

fn seg_w(ui: &mut Ui, o: &str) -> f32 {
    ui.measure(o, Style::new(size::SMALL, weight::SEMIBOLD, ui.t.text)) + 24.0
}

/// A control's value, in the interface font or the terminal's.
fn value_style(ink: Ink, mono: bool) -> Style {
    let mut st = Style::new(size::BODY, weight::REGULAR, ink.color);
    if mono {
        st.face = Face::Mono;
    }
    st
}

fn value_w(ui: &mut Ui, value: &str, ink: Ink, mono: bool) -> f32 {
    ui.measure(value, value_style(ink, mono))
}

/// The words beside a switch.
fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

/// A logo before a control, and the room it takes.
const MARK: f32 = 16.0;
const MARK_W: f32 = MARK + 10.0;

fn ctl_width(ui: &mut Ui, c: &Ctl) -> f32 {
    match c {
        Ctl::Switch { .. } => {
            let st = Style::new(size::BODY, weight::REGULAR, ui.t.text);
            ui.measure("On", st).max(ui.measure("Off", st)) + 12.0 + widgets::SWITCH_W
        }
        Ctl::Seg { options, mark, .. } => 4.0 + options.iter().map(|o| seg_w(ui, o)).sum::<f32>() + if mark.is_some() { MARK_W } else { 0.0 },
        // a long value (a reviewer's login) is cut rather than crowding the help out
        Ctl::Step { value, ink, mono, mark, press } => {
            let m = if mark.is_some() { MARK + 6.0 } else { 0.0 };
            let b = press.map_or(0.0, |label| 12.0 + widgets::button_width(ui, label).max(88.0));
            (value_w(ui, value, *ink, *mono).min(220.0) + m + 80.0).max(150.0) + b
        }
        Ctl::Link { value, ink } => value_w(ui, value, *ink, false).max(48.0) + 12.0 + 8.0 + 16.0 + 8.0,
        Ctl::Status { value, ink, spin, button } => {
            let mut w = ui.measure(value, ink.style(size::BODY)).min(260.0);
            if *spin {
                w += 18.0;
            }
            if let Some((label, _)) = button {
                w += 12.0 + widgets::button_width(ui, label).max(88.0);
            }
            w
        }
    }
}

/// Draw control `c` of setting `i` in `r` (its full width, `CTRL_H` high). `progress`: a note under the setting
/// already shows the job's spinner.
fn ctl(ui: &mut Ui, r: Rect, c: &Ctl, i: usize, id: PaneId, progress: bool) {
    let t = ui.t;
    let act = |n: usize| Action::View(id, n);
    match c {
        Ctl::Switch { on, live } => {
            // WinUI's toggle: what it's at, then the switch, against the right edge
            let at = Point::new(r.right() - widgets::SWITCH_W, r.y + (r.h - widgets::SWITCH_H) / 2.0);
            let st = Style::new(size::BODY, weight::REGULAR, if *on && !*live { t.muted } else { t.text });
            let words = Rect::new(r.x, r.y, at.x - 12.0 - r.x, r.h);
            ui.label_in(words, on_off(*on), st, Align::Right);
            ui.hit(words, act(INC + i));
            switch(ui, at, *on, *live, act(INC + i));
        }
        Ctl::Seg { options, current, mark, .. } => {
            let mut r = r;
            if let Some(m) = mark {
                ui.mark(*m, Rect::new(r.x, r.y, MARK, r.h), MARK, None);
                r = Rect { x: r.x + MARK_W, w: r.w - MARK_W, ..r };
            }
            widgets::control(ui, r, t.control);
            let cells: Vec<Rect> = {
                let mut x = r.x + 2.0;
                options.iter().map(|o| {
                    let c = Rect::new(x, r.y + 2.0, seg_w(ui, o), r.h - 4.0);
                    x += c.w;
                    c
                }).collect()
            };
            // the chosen one's plate glides over to a new choice, taking its width on the way
            if let Some(c) = current.and_then(|j| cells.get(j)) {
                let g = ui.glide(("settings-seg-plate", id, i), current, *c, crate::app::gui::kit::motion::Spring::new(0.34, 0.14));
                ui.panel(g, radius::CONTROL - 1.0, if t.light { Color::WHITE } else { t.text.with_alpha(0.09) }, t.stroke);
            }
            for (j, o) in options.iter().enumerate() {
                let c = cells[j];
                let on = *current == Some(j);
                if !on {
                    let hot = ui.hover_amount(("settings-seg", id, i, j), c);
                    if hot > 0.0 {
                        ui.round(c, radius::CONTROL - 1.0, t.text.with_alpha(0.045 * hot));
                    }
                }
                let st = Style::new(size::SMALL, if on { weight::SEMIBOLD } else { weight::MEDIUM }, if on { t.text } else { t.muted });
                ui.label_in(c, o, st, Align::Center);
                ui.hit(c, act(PICK + i * 16 + j));
            }
        }
        Ctl::Step { value, ink, mono, mark, press } => {
            let mut r = r;
            if let Some(label) = press {
                let bw = widgets::button_width(ui, label).max(88.0);
                widgets::button(ui, Rect::new(r.right() - bw, r.y, bw, r.h), label, widgets::Kind::Secondary, act(PRESS + i));
                r.w -= bw + 12.0;
            }
            let hot = ui.hover_amount(("settings-step-box", id, i), r);
            widgets::control(ui, r, t.control.mix(t.control_hover, hot));
            let l = Rect::new(r.x + 4.0, r.y + 4.0, 24.0, r.h - 8.0);
            let rr = Rect::new(r.right() - 28.0, r.y + 4.0, 24.0, r.h - 8.0);
            for (b, g, n) in [(l, CHEVRON_L, DEC + i), (rr, CHEVRON_R, INC + i)] {
                let hot = ui.hover_amount(("settings-step", id, n), b);
                if hot > 0.0 {
                    let down = ui.pressing && hot > 0.5;
                    ui.round(b, radius::CONTROL, t.text.with_alpha(if down { 0.04 } else { 0.07 * hot }));
                }
                ui.icon(b, g, size::BODY, t.muted.mix(t.text, hot));
                ui.hit(b, act(n));
            }
            let mid = Rect::new(l.right() + 4.0, r.y, rr.x - l.right() - 8.0, r.h);
            let st = value_style(*ink, *mono);
            match mark {
                Some(m) => {
                    // the login's logo, then its name, centred together
                    let b = ui.line(value, st, Some((mid.w - MARK - 6.0).max(10.0)));
                    let x = mid.x + (mid.w - MARK - 6.0 - b.w) / 2.0;
                    ui.mark(*m, Rect::new(x, r.y, MARK, r.h), MARK - 2.0, None);
                    ui.draw(&b, Point::new(x + MARK + 6.0, r.y + (r.h - b.h) / 2.0));
                }
                None => {
                    ui.label_in(mid, value, st, Align::Center);
                }
            }
            ui.hit(mid, act(INC + i));
        }
        Ctl::Link { value, ink } => {
            // a button that opens something: the value, then a chevron
            let hot = ui.hover_amount(("settings-link", id, i), r);
            let down = ui.pressing && hot > 0.5;
            widgets::control(ui, r, if down { t.control_pressed } else { t.control.mix(t.control_hover, hot) });
            let b = ui.line(value, value_style(*ink, false), Some((r.w - 44.0).max(10.0)));
            ui.draw(&b, Point::new(r.x + 12.0, r.y + (r.h - b.h) / 2.0));
            ui.icon(Rect::new(r.right() - 28.0, r.y, 20.0, r.h), CHEVRON_R, size::BODY, t.muted.mix(t.text, hot));
            ui.hit(r, act(INC + i));
        }
        Ctl::Status { value, ink, spin, button } => {
            let mut right = r.right();
            if let Some((label, kind)) = button {
                let bw = widgets::button_width(ui, label).max(88.0);
                let br = Rect::new(right - bw, r.y, bw, r.h);
                widgets::button(ui, br, label, *kind, act(INC + i));
                right = br.x - 12.0;
            }
            let room = (right - r.x - if *spin && !progress { 16.0 } else { 0.0 }).clamp(0.0, 260.0);
            let b = ui.line(value, ink.style(size::BODY), Some(room));
            let x = right - b.w;
            ui.draw(&b, Point::new(x, r.y + (r.h - b.h) / 2.0));
            if *spin && !progress {
                ui.spinner(Point::new(x - 11.0, r.y + r.h / 2.0), 4.5, 2.2, ink.color);
            }
        }
    }
}

/// An on / off switch, the kit's (40×20, WinUI's); `live` false shows an on that does nothing yet in grey.
fn switch(ui: &mut Ui, at: Point, on: bool, live: bool, action: Action) {
    if live || !on {
        widgets::switch(ui, at, on, action);
        return;
    }
    // the kit's switch, its accent swapped for grey (the same keys, so it doesn't jump when it comes alive)
    let t = ui.t;
    let r = Rect::new(at.x, at.y, widgets::SWITCH_W, widgets::SWITCH_H);
    let k = ui.ease(("switch", at.x as i32, at.y as i32), 1.0, 140.0);
    let hot = ui.hover_amount(("switch-hover", at.x as i32, at.y as i32), r.outset(3.0));
    let lit = t.text.with_alpha(if t.light { 0.28 } else { 0.3 });
    ui.round(r, r.h / 2.0, t.text.with_alpha(0.04 * hot).mix(lit, k));
    if k < 1.0 {
        ui.outline(r, r.h / 2.0, 1.0, t.muted.fade(1.0 - k));
    }
    let knob = Point::new(r.x + 10.0 + 20.0 * k, r.y + r.h / 2.0);
    ui.circle(knob, 6.0 + hot, t.muted.mix(if t.light { Color::WHITE } else { t.text.mix(t.muted, 0.4) }, k));
    ui.hit(r.outset(3.0), action);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_terminal_ui_progress_note() {
        let t = crate::theme::get("graphite");
        let note = super::super::progress(3, 5, "checking its SHA-256 · 12s", &t);
        assert_eq!(progress_of(&note), Some((3, 5, "3 of 5 · checking its SHA-256 · 12s")));
        let all_done = super::super::progress(3, 3, "replacing bro · 9s", &t);
        assert_eq!(progress_of(&all_done).map(|p| (p.0, p.1)), Some((3, 3)));
        assert_eq!(progress_of(&[Span::raw("✓ installed")]), None);
    }

    #[test]
    fn spinner_frames_come_off_the_value() {
        assert_eq!(spinning(&format!("{} updating", super::super::spinner(Instant::now()))), Some("updating"));
        assert_eq!(spinning("2.0.29 → 2.1.0"), None);
        assert_eq!(spinning(""), None);
    }

    #[test]
    fn segments_know_their_option_and_resets_their_target() {
        let mut st = Settings::default();
        assert_eq!(option(Row::Bro(BroOpt::Rain), &st), RAIN.iter().position(|r| *r == st.rain));
        assert_eq!(option(Row::Watch(WatchOpt::Model), &st), Some(0));
        st.watchdog.model = "claude-opus-4-1".into();
        assert_eq!(option(Row::Watch(WatchOpt::Model), &st), None, "a model off the list has no segment");
        assert_eq!(resettable(Row::Watch(WatchOpt::Model), &st), Some("bro's default · r"));
        assert_eq!(resettable(Row::Watch(WatchOpt::Wake), &st), None);
        assert_eq!(resettable(Row::Preset, &st), None);
        let k = KNOBS.iter().position(|k| k.id == "telemetry").unwrap();
        st.claude_env.set_choice(&KNOBS[k], 1);
        assert_eq!(option(Row::Knob(k), &st), Some(1));
        assert_eq!(resettable(Row::Knob(k), &st), Some("reset to preset · r"));
        assert_eq!(resettable(Row::Preset, &st), Some("reset to preset · r"));
    }

    #[test]
    fn skip_agent_summaries_uses_the_shared_switch_in_both_states() {
        let k = KNOBS.iter().position(|k| k.id == bro_core::agent_summaries::KNOB).unwrap();
        for on in [false, true] {
            let mut settings = Settings::default();
            settings.claude_env.set_choice(&KNOBS[k], usize::from(on));
            let (tx, _rx) = std::sync::mpsc::channel();
            let svc = crate::services::Services::offline(settings, tx.clone());
            let theme = crate::theme::get("graphite");
            let mut actions = vec![];
            let cx = Cx { id: 1, theme: &theme, svc: &svc, tx: &tx, actions: &mut actions, focused: true };
            let v = SettingsView::default();
            let st = svc.settings();
            with_ui(|ui| {
                let page = lay_out(&v, ui, Section::Claude, 6, 700.0, true, &rows(), &st, &cx);
                let item = laid(&page, Row::Knob(k));
                assert!(matches!(item.ctl, Ctl::Switch { on: value, .. } if value == on));
                assert_eq!(item.notes.len(), if on { 2 } else { 1 });
                assert!(matches!(item.notes.last(), Some(Note::Source(_))), "credit stays visible in either state");
            });
            assert_eq!(resettable(Row::Knob(k), &st), on.then_some("bro's default · r"));
        }
    }

    #[test]
    fn source_credit_click_and_keyboard_open_the_original_post_without_toggling() {
        use crate::pane::Pane;
        use crossterm::event::{KeyCode, KeyEvent};
        let k = KNOBS.iter().position(|k| k.id == bro_core::agent_summaries::KNOB).unwrap();
        let row = rows().iter().position(|r| *r == Row::Knob(k)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let svc = crate::services::Services::offline(Settings::default(), tx.clone());
        let theme = crate::theme::get("graphite");
        let mut actions = vec![];
        let mut cx = Cx { id: 1, theme: &theme, svc: &svc, tx: &tx, actions: &mut actions, focused: true };
        let mut view = SettingsView::default();
        click(&mut view, SOURCE + row, Point::new(0.0, 0.0), KeyModifiers::NONE, 1, &mut cx);
        assert_eq!(view.sel, 0, "the credit doesn't select or change the setting");
        view.sel = row;
        assert!(view.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE), &mut cx));
        assert!(!svc.settings().claude_env.skip_agent_summaries());
        let links: Vec<_> = rx.try_iter().filter_map(|event| match event {
            crate::pane::Event::OpenLink(url) => Some(url),
            _ => None,
        }).collect();
        assert_eq!(links, [bro_core::agent_summaries::SOURCE_URL, bro_core::agent_summaries::SOURCE_URL]);
    }

    #[test]
    fn headings_are_sentence_case() {
        assert_eq!(sentence("next Claude launch sets"), "Next Claude launch sets");
        assert_eq!(sentence("long runs"), "Long runs");
        assert_eq!(sentence(""), "");
    }

    /// A frame's drawing context with no window.
    fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> R {
        let theme = crate::theme::get("graphite");
        let tokens = Tokens::from_theme(&theme);
        let mono = crate::fonts::get("jetbrains-mono").map(|f| f.data).unwrap_or(&[]);
        let mut text = bro_gfx::Text::new(mono, crate::fonts::SYMBOLS.data, false);
        text.set_mono(14.0, 1.18);
        let mut scene = bro_gfx::Scene::new();
        let mut hits = vec![];
        let mut anim = kit::Anims::default();
        let mut ui = Ui {
            scene: &mut scene,
            text: &mut text,
            t: &tokens,
            theme: &theme,
            scale: 1.0,
            pointer: None,
            pressing: false,
            hits: &mut hits,
            top_layer: 0,
            anim: &mut anim,
            now: Instant::now(),
            time: 0.0,
            ticking: false,
            screen: Rect::new(0.0, 0.0, 1200.0, 800.0),
        };
        f(&mut ui)
    }

    fn laid(page: &Page, row: Row) -> &Laid {
        let i = rows().iter().position(|r| *r == row).unwrap();
        page.pieces
            .iter()
            .flat_map(|p| match p {
                Piece::Group { items, .. } => items.iter().collect(),
                _ => vec![],
            })
            .find(|l| l.i == i)
            .unwrap()
    }

    #[test]
    fn narrow_voice_key_stacks_controls_without_overlapping_the_description() {
        crate::testkit::isolate();
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = crate::services::Services::offline(Settings::default(), tx.clone());
        svc.update(|state| {
            state.settings.voice.enabled = true;
            state.settings.voice.hotkey = Some("f13".into());
        });
        let theme = crate::theme::get("graphite");
        let mut actions = vec![];
        let cx = Cx { id: 1, theme: &theme, svc: &svc, tx: &tx, actions: &mut actions, focused: true };
        let view = SettingsView::default();
        with_ui(|ui| {
            for width in [320.0, 420.0, 640.0] {
                let page = lay_out(&view, ui, Section::Voice, 3, width, false, &rows(), &svc.settings(), &cx);
                let retry = laid(&page, Row::Voice(VoiceOpt::Key));
                if width <= 420.0 {
                    assert!(retry.stacked);
                    assert!(retry.h >= 2.0 * PAD_Y + retry.text_h + 12.0 + CTRL_H);
                }
                assert!(retry.label.w <= width - 2.0 * PAD_X + 1.0);
                assert!(retry.ctl_w <= width - 2.0 * PAD_X);
            }
        });
    }

    #[test]
    fn appearance_exposes_custom_editor_demo_and_file_controls() {
        crate::testkit::isolate();
        crate::fonts::TEST_APP_WINDOW.with(|w|w.set(true));
        let(tx,_rx)=std::sync::mpsc::channel();
        let svc=crate::services::Services::offline(Settings::default(),tx.clone());
        let theme=crate::theme::get("graphite");let mut actions=vec![];
        let mut cx=Cx{id:1,theme:&theme,svc:&svc,tx:&tx,actions:&mut actions,focused:true};
        let mut view=SettingsView::default();let all=rows();
        with_ui(|ui| {
            for width in [320.0,480.0,MAX_W] {
                let page=lay_out(&view,ui,Section::Appearance,0,width,false,&all,&svc.settings(),&cx);
                for option in [BroOpt::CustomTheme,BroOpt::ThemeDemo,BroOpt::ImportTheme,BroOpt::ExportTheme] {
                    let row=laid(&page,Row::Bro(option));assert!(matches!(&row.ctl,Ctl::Link{..}));
                    if let Ctl::Link{value,..}=&row.ctl {assert_eq!(value,&option.value(&cx),"action rows never render as an off switch");}
                    assert!(row.ctl_w <= width-2.0*PAD_X);
                }
            }
        });
        for(option,target) in [(BroOpt::CustomTheme,0),(BroOpt::ThemeDemo,3),(BroOpt::ImportTheme,1),(BroOpt::ExportTheme,2)] {
            view.sel=all.iter().position(|r|*r==Row::Bro(option)).unwrap();view.step(1,&mut cx);
            assert!(matches!(cx.actions.last(),Some(crate::pane::Action::ThemeControl(n))if *n==target));
        }
        crate::fonts::TEST_APP_WINDOW.with(|w|w.set(false));
    }

    #[test]
    fn font_picker_arrow_targets_stay_fixed_across_fonts_and_descriptions() {
        crate::testkit::isolate();
        crate::fonts::TEST_APP_WINDOW.with(|w| w.set(true));
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = crate::services::Services::offline(Settings::default(), tx.clone());
        let theme = crate::theme::get("graphite");
        let mut actions = vec![];
        let cx = Cx { id: 1, theme: &theme, svc: &svc, tx: &tx, actions: &mut actions, focused: true };
        let v = SettingsView::default();
        let all = rows();
        let row = all.iter().position(|r| *r == Row::Bro(BroOpt::Font)).unwrap();
        with_ui(|ui| {
            for width in [480.0, 640.0, MAX_W] {
                let mut expected = None;
                for font in std::iter::once(None).chain(crate::fonts::FONTS.iter().map(Some)) {
                    let mut settings = svc.settings();
                    settings.font = font.map(|f| f.id.to_string());
                    svc.set_settings_unsaved(settings);
                    ui.text.set_mono_font(font.unwrap_or(&crate::fonts::FONTS[0]).data);
                    ui.text.set_mono(14.0, 1.18);
                    let page = lay_out(&v, ui, Section::Appearance, 0, width, true, &all, &svc.settings(), &cx);
                    let font_row = laid(&page, Row::Bro(BroOpt::Font));
                    ui.hits.clear();
                    let r = Rect::new(20.0, 40.0 + font_row.y, width, font_row.h);
                    item(ui, font_row, r, true, true, 1, card_fill(ui.t), false);
                    let target = |n| ui.hits.iter().find(|h| matches!(h.action, Action::View(1, action) if action == n)).unwrap().rect;
                    let geometry = (target(DEC + row), target(INC + row));
                    if let Some(expected) = expected {
                        assert_eq!(geometry, expected, "font: {:?}, width: {width}", font.map(|f| f.id));
                    } else { expected = Some(geometry); }
                }
            }
        });
        crate::fonts::TEST_APP_WINDOW.with(|w| w.set(false));
    }

    /// What the demo never shows: a JustTools update, Smart Paste switching and bro updating itself turn into a
    /// spinner with the step's words and one segment per step, the sections' summaries spin, and no button offers
    /// what enter would ignore meanwhile.
    #[test]
    fn running_jobs_show_spinners_and_steps() {
        use crate::services::justtools::{Job, JobKind};
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = crate::services::Services::offline(Settings::default(), tx.clone());
        svc.update(|st| {
            st.justtools.checked = true;
            st.justtools.job = Some(Job { kind: JobKind::Update, step: bro_core::justtools::Step::Verify, started: Instant::now() });
            st.justtools.paste_busy = Some(Instant::now());
            st.updates.job = Some(crate::services::updates::Job { step: bro_core::self_update::Step::Verify, started: Instant::now() });
        });
        let theme = crate::theme::get("graphite");
        let mut actions = vec![];
        let cx = Cx { id: 1, theme: &theme, svc: &svc, tx: &tx, actions: &mut actions, focused: true };
        let v = SettingsView::default();
        let st = svc.settings();
        let all = rows();
        with_ui(|ui| {
            let page = lay_out(&v, ui, Section::Integrations, 5, 700.0, true, &all, &st, &cx);
            let tools = laid(&page, Row::Tool(ToolOpt::Install));
            assert!(matches!(&tools.ctl, Ctl::Status { value, spin: true, button: None, .. } if value == "updating"));
            assert!(tools.progress, "the note under it carries the spinner");
            match tools.notes.as_slice() {
                [Note::Progress { at: 3, of: 5, .. }] => {}
                _ => panic!("one progress note, step 3 of 5"),
            }
            if bro_core::justpaste::supported() {
                let paste = laid(&page, Row::Tool(ToolOpt::SmartPaste));
                assert!(matches!(&paste.ctl, Ctl::Status { value, spin: true, button: None, .. } if value == "switching"));
            }
            let page = lay_out(&v, ui, Section::Updates, 6, 700.0, true, &all, &st, &cx);
            let version = laid(&page, Row::Update(UpdOpt::Version));
            assert!(matches!(&version.ctl, Ctl::Status { value, spin: true, button: None, .. } if value == "updating"));
            match version.notes.as_slice() {
                [Note::Progress { at: 2, of: 3, .. }] => {}
                _ => panic!("one progress note, step 2 of 3"),
            }
        });
        assert!(spinning(&v.summary(Section::Integrations, &cx).content).is_some(), "the list spins beside Integrations");
        assert!(spinning(&v.summary(Section::Updates, &cx).content).is_some(), "and beside Updates");
    }

    /// The skill downloading on its own: its row spins "adding" while JustTools itself stays put.
    #[test]
    fn a_skill_download_spins_on_its_own_row() {
        use crate::services::justtools::{Job, JobKind};
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = crate::services::Services::offline(Settings::default(), tx.clone());
        svc.update(|st| {
            st.justtools.checked = true;
            st.justtools.job = Some(Job { kind: JobKind::Skill, step: bro_core::justtools::Step::Skill, started: Instant::now() });
        });
        let theme = crate::theme::get("graphite");
        let mut actions = vec![];
        let cx = Cx { id: 1, theme: &theme, svc: &svc, tx: &tx, actions: &mut actions, focused: true };
        let v = SettingsView::default();
        let st = svc.settings();
        let all = rows();
        with_ui(|ui| {
            // the skill sits under Skills, JustTools itself under Integrations
            let page = lay_out(&v, ui, Section::Skills, 8, 700.0, true, &all, &st, &cx);
            let skill = laid(&page, Row::Tool(ToolOpt::Skill));
            assert!(matches!(&skill.ctl, Ctl::Status { value, spin: true, .. } if value == "adding"));
            let page = lay_out(&v, ui, Section::Integrations, 7, 700.0, true, &all, &st, &cx);
            let tools = laid(&page, Row::Tool(ToolOpt::Install));
            assert!(!tools.progress && matches!(&tools.ctl, Ctl::Status { spin: false, .. }));
        });
    }
}
