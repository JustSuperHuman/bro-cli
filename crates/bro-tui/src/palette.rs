//! The command palette (alt+p): every action with its current key, themes with live preview, recent launches.

use crate::fuzzy;
use crate::keymap::{Act, Keymap};
use crate::recents::Recent;
use crate::theme::Theme;
use crate::ui::{self, fg, muted};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::Span,
};

/// What a palette entry does.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Act(Act),
    Automation,
    Browser,
    Theme(String),
    CustomizeTheme,
    ImportTheme,
    ExportTheme,
    /// Switch the Claude env preset (`claude_env::PRESETS` id).
    ClaudePreset(String),
    /// Caveman mode for new sessions: a level, or None for off.
    Caveman(Option<bro_core::caveman::Level>),
    /// The desktop app's window: solid, acrylic or glass.
    Material(bro_core::config::Material),
    Recent(usize),
    /// Tile one project's sessions (its key), or every session (None).
    Tiles(Option<String>),
    /// Go to a session (the session tabs' "+N" lists them).
    Session(crate::pane::PaneId),
    /// The JustGains showcase for screenshots: a Claude session, usage, new session and tokens in splits.
    Showcase,
}

/// One entry.
#[derive(Clone, Debug)]
pub struct Item {
    pub icon: &'static str,
    pub label: String,
    pub hint: String,
    pub cmd: Cmd,
    /// themes: (its background, a few of its colours), drawn on the right
    pub swatch: Option<(ratatui::style::Color, [ratatui::style::Color; 5])>,
}

/// What a key did.
pub enum Out {
    None,
    /// closed; restore the theme it was opened with
    Cancel,
    Run(Cmd),
}

/// The palette state.
pub struct Palette {
    pub query: String,
    pub sel: usize,
    pub items: Vec<Item>,
    /// theme to restore on Esc (live preview)
    pub theme_before: String,
}

fn icon_for(a: Act) -> &'static str {
    use Act::*;
    match a {
        NewSession | QuickAgent | NewShell => "rocket",
        Usage | RefreshUsage => "gauge",
        Profiles => "account",
        Proxy => "proxy",
        Bridge => "bridge",
        SwitchComputer | Computers => "remote",
        Settings | QuickInstall => "settings",
        Sounds => "sound",
        Skills | Quips => "skills",
        Setup => "rocket",
        Themes => "theme",
        Help => "help",
        Quit => "quit",
        Close => "close",
        Split | SplitRight | SplitDown | Zoom => "split",
        _ => "window",
    }
}

impl Palette {
    /// Every action (with its live key), recent launches, then every theme.
    pub fn new(km: &Keymap, recents: &[Recent], themes: &[String], current_theme: &str, query: &str) -> Palette {
        let mut items = vec![];
        items.push(Item { icon: "split", label: "JustGains showcase: Claude, profile usage, new session and tokens in split panes (screenshots)".into(), hint: String::new(), cmd: Cmd::Showcase, swatch: None });
        items.push(Item { icon: "remote", label: "Browser: control your signed-in tabs".into(), hint: String::new(), cmd: Cmd::Browser, swatch: None });
        items.push(Item { icon: "remote", label: "Browser and computer: install and configure JustBrowse and CUA".into(), hint: String::new(), cmd: Cmd::Automation, swatch: None });
        for (i, r) in recents.iter().take(5).enumerate() {
            let who = r.provider_id.clone().or_else(|| r.profile_id.clone()).unwrap_or_default();
            items.push(Item {
                icon: "history",
                label: format!("launch {} · {who} · {} — {}", r.harness.label(), r.model.as_deref().map(crate::services::launch::short_model).unwrap_or_else(|| "default".into()), crate::util::short_path(&r.cwd, 30)),
                hint: "recent".into(),
                cmd: Cmd::Recent(i),
                swatch: None,
            });
        }
        for a in Act::all() {
            if matches!(a, Act::Jump(n) if n > 3) || matches!(a, Act::ShowTab(n) if n > 0) {
                continue; // jump 1–3 is enough to show the pattern; each project has its own tiles entry
            }
            items.push(Item { icon: icon_for(a), label: a.describe(), hint: km.primary(a), cmd: Cmd::Act(a), swatch: None });
        }
        items.push(Item { icon: "theme", label: "theme customize · create a live custom theme…".into(), hint: String::new(), cmd: Cmd::CustomizeTheme, swatch: None });
        items.push(Item { icon: "theme", label: "theme import · T3 Code or VS Code JSON…".into(), hint: String::new(), cmd: Cmd::ImportTheme, swatch: None });
        items.push(Item { icon: "theme", label: "theme export · save a T3 Code JSON copy".into(), hint: String::new(), cmd: Cmd::ExportTheme, swatch: None });
        for t in themes {
            let mine = if crate::theme::is_custom(t) { " · yours" } else { "" };
            let now = if t == current_theme { " · current" } else { "" };
            let th = crate::theme::get(t);
            let kind = if th.is_light() { " · light" } else if th.painted() { " · dark" } else { "" };
            let swatch = Some((th.bg, th.swatch()));
            items.push(Item { icon: "theme", label: format!("theme {}{kind}{mine}{now}", crate::theme::label(&th)), hint: if th.imported.is_some() { t.clone() } else { String::new() }, cmd: Cmd::Theme(t.clone()), swatch });
        }
        Palette { query: query.to_string(), sel: 0, items, theme_before: current_theme.to_string() }
    }

    /// Add one entry per Claude env preset (after the actions, before the themes).
    pub fn with_presets(mut self, current: &str) -> Palette {
        let at = self.items.iter().position(|i| matches!(i.cmd, Cmd::Theme(_))).unwrap_or(self.items.len());
        let presets = bro_core::claude_env::PRESETS.iter().map(|p| Item {
            icon: "key",
            label: format!("claude preset {}{} — {}", p.label.to_lowercase(), if p.id == current { " · current" } else { "" }, p.help),
            hint: String::new(),
            cmd: Cmd::ClaudePreset(p.id.into()),
            swatch: None,
        });
        self.items.splice(at..at, presets);
        self
    }

    /// Add one entry per caveman level and "caveman off", before the themes.
    pub fn with_caveman(mut self, current: Option<bro_core::caveman::Level>) -> Palette {
        use bro_core::caveman::Level;
        let at = self.items.iter().position(|i| matches!(i.cmd, Cmd::Theme(_))).unwrap_or(self.items.len());
        let now = |l: Option<Level>| if l == current { " · current" } else { "" };
        let off = Item { icon: "caveman", label: format!("caveman off{} — agents write normally", now(None)), hint: String::new(), cmd: Cmd::Caveman(None), swatch: None };
        let levels = Level::ALL.into_iter().map(|l| Item {
            icon: "caveman",
            label: format!("caveman mode {}{} — {}", l.id(), now(Some(l)), l.help()),
            hint: String::new(),
            cmd: Cmd::Caveman(Some(l)),
            swatch: None,
        });
        self.items.splice(at..at, levels.chain([off]));
        self
    }

    /// One entry per window material (the desktop app's), before the themes.
    pub fn with_materials(mut self, current: bro_core::config::Material) -> Palette {
        use bro_core::config::Material;
        let at = self.items.iter().position(|i| matches!(i.cmd, Cmd::Theme(_))).unwrap_or(self.items.len());
        let blurb = |m: Material| match m {
            Material::Solid => "the theme's colours, edge to edge",
            Material::Acrylic => "your desktop behind bro, frosted",
            Material::Glass => "see-through, nothing frosted",
        };
        let items = Material::ALL.into_iter().map(|m| Item {
            icon: "theme",
            label: format!("window {}{} — {}", m.id(), if m == current { " · current" } else { "" }, blurb(m)),
            hint: String::new(),
            cmd: Cmd::Material(m),
            swatch: None,
        });
        self.items.splice(at..at, items);
        self
    }

    /// One "tiles" entry per project with sessions, and All, first: (key, name, sessions).
    pub fn with_tiles(mut self, projects: &[(String, String, usize)], all: usize) -> Palette {
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let entry = |key: Option<String>, label: String| Item { icon: "window", label, hint: String::new(), cmd: Cmd::Tiles(key), swatch: None };
        let tiles = std::iter::once(entry(None, format!("tiles All — every session side by side · {all} session{}", plural(all))))
            .chain(projects.iter().map(|(key, name, n)| entry(Some(key.clone()), format!("tiles {name} — just its sessions · {n} session{}", plural(*n)))));
        self.items.splice(0..0, tiles);
        self
    }

    /// One "session" entry per session the session tabs list, last: (pane, its name, its project).
    pub fn with_sessions(mut self, sessions: &[(crate::pane::PaneId, String, String)]) -> Palette {
        let items = sessions.iter().map(|(id, name, project)| Item { icon: "window", label: format!("session {name} — {project}"), hint: String::new(), cmd: Cmd::Session(*id), swatch: None });
        self.items.extend(items);
        self
    }

    /// Indices of matching items, best first.
    pub fn matches(&self) -> Vec<usize> {
        // the theme picker ("theme ") lists every theme in its own order: neutral, painted, accent, yours
        if self.query.trim() == "theme" {
            return self.items.iter().enumerate().filter(|(_, i)| matches!(i.cmd, Cmd::Theme(_))).map(|(n, _)| n).collect();
        }
        // every project's tiles, or (the session tabs' "+N") every session they list
        if self.query.trim() == "tiles" {
            return self.items.iter().enumerate().filter(|(_, i)| matches!(i.cmd, Cmd::Tiles(_))).map(|(n, _)| n).collect();
        }
        if self.query.trim() == "sessions" {
            return self.items.iter().enumerate().filter(|(_, i)| matches!(i.cmd, Cmd::Session(_))).map(|(n, _)| n).collect();
        }
        fuzzy::filter(&self.query, &self.items, |i| format!("{} {}", i.label, i.hint))
    }

    /// The highlighted theme, for live preview.
    pub fn preview(&self) -> Option<String> {
        let m = self.matches();
        match m.get(self.sel).map(|&i| &self.items[i].cmd) {
            Some(Cmd::Theme(t)) => Some(t.clone()),
            _ => None,
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        let m = self.matches();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc => return Out::Cancel,
            KeyCode::Enter => return m.get(self.sel).map(|&i| Out::Run(self.items[i].cmd.clone())).unwrap_or(Out::None),
            KeyCode::Down | KeyCode::Tab => self.sel = (self.sel + 1).min(m.len().saturating_sub(1)),
            KeyCode::Up | KeyCode::BackTab => self.sel = self.sel.saturating_sub(1),
            KeyCode::PageDown => self.sel = (self.sel + 10).min(m.len().saturating_sub(1)),
            KeyCode::PageUp => self.sel = self.sel.saturating_sub(10),
            KeyCode::Char('n' | 'j') if ctrl => self.sel = (self.sel + 1).min(m.len().saturating_sub(1)),
            KeyCode::Char('p' | 'k') if ctrl => self.sel = self.sel.saturating_sub(1),
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.sel = 0;
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.sel = 0;
            }
            KeyCode::Char(c) if !ctrl => {
                self.query.push(c);
                self.sel = 0;
            }
            _ => {}
        }
        Out::None
    }

    pub fn draw(&self, f: &mut Frame, screen: Rect, t: &Theme) {
        let m = self.matches();
        let inner = ui::popup(f, screen, 76, 22, &format!("{}palette", ui::lead("search")), t);
        let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
        let mut q = vec![Span::styled("› ", ui::bold_accent(t))];
        if self.query.is_empty() {
            q.push(Span::styled("type a command, a theme, a recent launch…", muted(t)));
        } else {
            q.push(Span::styled(self.query.clone(), ui::bold()));
        }
        q.push(Span::styled("▏", ui::accent(t)));
        ui::line_lr(f, Rect { height: 1, ..inner }, q, vec![Span::styled(format!("{} ", m.len()), muted(t))]);
        let rows = inner.height.saturating_sub(2) as usize;
        let start = self.sel.saturating_sub(rows.saturating_sub(1));
        for (row, &i) in m.iter().skip(start).take(rows).enumerate() {
            let it = &self.items[i];
            let on = start + row == self.sel;
            let style = if on { Style::default().fg(t.accent).add_modifier(Modifier::BOLD) } else { Style::default() };
            let left = vec![Span::styled(if on { "▌ " } else { "  " }, ui::accent(t)), Span::styled(ui::lead(it.icon), if on { ui::accent(t) } else { muted(t) }), Span::styled(it.label.clone(), style)];
            let right = match it.swatch {
                // the theme's own colours on its own background
                Some((bg, colors)) => {
                    let base = Style::default().bg(bg);
                    let mut v = vec![Span::styled(" ", base)];
                    v.extend(colors.iter().map(|c| Span::styled("● ", base.fg(*c))));
                    v.push(Span::raw(" "));
                    v
                }
                None => vec![Span::styled(format!("{} ", it.hint), if on { fg(t.shine).add_modifier(Modifier::BOLD) } else { muted(t) })],
            };
            ui::line_lr(f, Rect { y: inner.y + 2 + row as u16, height: 1, ..inner }, left, right);
        }
        if m.is_empty() {
            ui::line(f, Rect { y: inner.y + 2, height: 1, ..inner }, vec![Span::styled("  nothing matches", muted(t))]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_actions_with_live_keys_and_previews_themes() {
        let km = Keymap::default();
        let mut p = Palette::new(&km, &[], &["ultra".into(), "ocean".into()], "ultra", "");
        let usage = p.items.iter().find(|i| i.cmd == Cmd::Act(Act::Usage)).unwrap();
        assert_eq!(usage.hint, "alt+u");
        for c in "ocean".chars() {
            p.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(p.preview().as_deref(), Some("ocean"));
        assert!(matches!(p.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), Out::Run(Cmd::Theme(t)) if t == "ocean"));
        assert!(matches!(p.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)), Out::Cancel));
    }
}
