//! "Open project": pick a folder to add to the sidebar. Suggestions are the folders your earlier sessions
//! ran in (newest first) that aren't open yet. Typing a path ("~/code/x", "F:\x") autocompletes it: the
//! folders inside the typed parent that start with what you've typed are listed, and Tab completes.

/// Drawn by the desktop app (`bro gui`).
#[cfg(feature = "gui")]
pub(crate) mod gui;

use crate::fuzzy;
use crate::panes::far::Computer;
use crate::theme::Theme;
use crate::ui::{self, fg, muted};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Frame, layout::Rect, text::Span};
use parking_lot::Mutex;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::Arc;

/// Folder completions listed at most.
const MAX_COMPLETIONS: usize = 60;

pub struct FolderPicker {
    pub filter: String,
    pub sel: usize,
    /// suggestions, best first
    pub dirs: Vec<PathBuf>,
    /// the current list: (path, kind)
    view: Vec<(PathBuf, Kind)>,
    /// row rects from the last draw: (rect, index into the list)
    pub hits: Vec<(Rect, usize)>,
    pub(crate) pending: Option<uuid::Uuid>,
    pub(crate) error: Option<String>,
    /// The folders are another computer's: its Bro finds them.
    away: Option<Finder>,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// Looks folders up on another computer, a question at a time: the newest one typed is the one that's asked next.
struct Finder {
    on: Arc<Computer>,
    wake: Wake,
    asked: Arc<Mutex<Asked>>,
}

#[derive(Default)]
struct Asked {
    /// typed since the last question went out
    want: Option<String>,
    asking: bool,
    /// (what was typed, the folders for it)
    got: Option<(String, Vec<PathBuf>)>,
    /// its home folder, once it has said
    home: Option<String>,
}

impl Finder {
    fn ask(&self, typed: &str) {
        let mut a = self.asked.lock();
        a.want = Some(typed.to_string());
        if std::mem::replace(&mut a.asking, true) {
            return;
        }
        let (on, wake, asked) = (self.on.clone(), self.wake.clone(), self.asked.clone());
        std::thread::spawn(move || {
            loop {
                let typed = {
                    let mut a = asked.lock();
                    match a.want.take() {
                        Some(q) => q,
                        None => {
                            a.asking = false;
                            return;
                        }
                    }
                };
                // (a line that's down answers nothing: what's listed already stays)
                if let Ok(said) = on.link.call("GET", &format!("/api/folders?q={}", bro_bridge::link::escape(&typed)), None) {
                    let mut a = asked.lock();
                    a.home = said["home"].as_str().filter(|h| !h.is_empty()).map(str::to_string).or(a.home.take());
                    a.got = Some((typed, folders(&said)));
                }
                wake();
            }
        });
    }

    /// `typed` as that computer would write it: "~/x" from its home, once it's known.
    fn whole(&self, typed: &str) -> Option<PathBuf> {
        let Some(rest) = typed.strip_prefix('~') else { return Some(PathBuf::from(typed)) };
        let home = self.asked.lock().home.clone()?;
        let sep = if home.contains('\\') { '\\' } else { '/' };
        let rest = rest.trim_start_matches(['/', '\\']);
        Some(PathBuf::from(if rest.is_empty() { home } else { format!("{}{sep}{rest}", home.trim_end_matches(['/', '\\'])) }))
    }
}

fn folders(said: &serde_json::Value) -> Vec<PathBuf> {
    said["folders"].as_array().into_iter().flatten().filter_map(|f| f["path"].as_str()).map(PathBuf::from).collect()
}

/// Why a row is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// from your history
    Suggested,
    /// exactly what you typed
    Typed,
    /// a folder inside the typed parent
    Completion,
}

pub enum Outcome {
    None,
    Close,
    Open(PathBuf),
    Create(PathBuf, uuid::Uuid),
}

impl FolderPicker {
    pub fn new(dirs: Vec<PathBuf>) -> FolderPicker {
        let mut p = FolderPicker { filter: String::new(), sel: 0, dirs, view: vec![], hits: vec![], pending: None, error: None, away: None };
        p.refresh();
        p
    }

    /// Pick from the folders of the computer `on`.
    pub fn on_computer(mut self, on: Arc<Computer>, wake: Wake) -> FolderPicker {
        self.away = Some(Finder { on, wake, asked: Arc::default() });
        self.refresh();
        self
    }

    pub fn is_away(&self) -> bool {
        self.away.is_some()
    }

    /// Before drawing: folders found on the other computer for what's typed now join the list.
    pub fn settle(&mut self) {
        let typed = unquote_path(self.filter.trim()).to_string();
        let Some(finder) = &self.away else { return };
        let Some((_, found)) = finder.asked.lock().got.take_if(|(q, _)| *q == typed) else { return };
        let chosen = self.view.get(self.sel).map(|(p, _)| p.clone());
        let whole = finder.whole(&typed);
        let path = looks_like_path(&typed);
        let mut view: Vec<(PathBuf, Kind)> = if path { whole.into_iter().map(|p| (p, Kind::Typed)).collect() } else { self.suggested(&typed) };
        for p in found {
            if !view.iter().any(|(have, _)| same_path(have, &p)) {
                view.push((p, if path { Kind::Completion } else { Kind::Suggested }));
            }
        }
        self.sel = chosen.and_then(|c| view.iter().position(|(p, _)| *p == c)).unwrap_or(0);
        self.view = view;
    }

    fn suggested(&self, typed: &str) -> Vec<(PathBuf, Kind)> {
        fuzzy::filter(typed, &self.dirs, |p| p.to_string_lossy().to_string()).into_iter().map(|i| (self.dirs[i].clone(), Kind::Suggested)).collect()
    }

    pub fn view(&self) -> &[(PathBuf, Kind)] {
        &self.view
    }

    /// Recompute the list after the filter changed.
    fn refresh(&mut self) {
        self.sel = 0;
        self.error = None;
        let f = unquote_path(self.filter.trim());
        if let Some(finder) = &self.away {
            finder.ask(f);
            self.view = if looks_like_path(f) {
                // until it answers: what's typed, and the folders listed already that it still fits
                let whole = finder.whole(f);
                let want = whole.as_ref().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
                let fits = self.view.drain(..).filter(|(p, k)| *k == Kind::Completion && whole.as_ref() != Some(p) && p.to_string_lossy().to_lowercase().starts_with(&want));
                whole.clone().into_iter().map(|p| (p, Kind::Typed)).chain(fits).collect()
            } else {
                self.suggested(f)
            };
            return;
        }
        self.view = if looks_like_path(f) {
            let (parent, partial) = split_typed(f);
            let mut v = vec![];
            let typed = expand(f);
            if typed.is_dir() || !partial.is_empty() || typed.file_name().is_some() {
                v.push((typed.clone(), Kind::Typed));
            }
            v.extend(complete(&parent, &partial).into_iter().filter(|p| *p != typed).map(|p| (p, Kind::Completion)));
            v
        } else {
            self.suggested(f)
        };
    }

    /// Tab: complete the typed path to the selected folder (or the only one), ready for the next level.
    fn tab_complete(&mut self) {
        let target = match self.view.get(self.sel) {
            Some((p, Kind::Completion)) => Some(p.clone()),
            Some((_, Kind::Typed)) => self.view.iter().find(|(_, k)| *k == Kind::Completion).map(|(p, _)| p.clone()),
            Some((p, Kind::Suggested)) => Some(p.clone()),
            None => None,
        };
        if let Some(p) = target {
            let mut s = if self.is_away() { p.to_string_lossy().into_owned() } else { shorten_home(&p) };
            if !s.ends_with(['/', '\\']) {
                s.push(if s.contains('/') && !s.contains('\\') { '/' } else { MAIN_SEPARATOR });
            }
            self.filter = s;
            self.refresh();
        }
    }

    pub fn paste(&mut self, s: &str) {
        if self.pending.is_some() {
            return;
        }
        let s = s.trim();
        // Explorer's "Copy as path" wraps the directory in quotes. A complete path
        // replaces a recent-folder search; partial names still append for completion.
        let s = unquote_path(s);
        if s.is_empty() || s.chars().any(char::is_control) {
            return;
        }
        if looks_like_path(s) && (s.contains(['/', '\\']) || s.ends_with(':') || s == "~") {
            self.filter.clear();
        }
        self.filter.push_str(s);
        self.refresh();
    }

    /// Click a row: select it; clicking the selected row opens it.
    pub fn click(&mut self, pos: ratatui::layout::Position) -> Outcome {
        if self.pending.is_some() {
            return Outcome::None;
        }
        let Some(&(_, i)) = self.hits.iter().find(|(r, _)| r.contains(pos)) else { return Outcome::None };
        if i == self.sel {
            return self.open_selected();
        }
        self.sel = i;
        self.error = None;
        Outcome::None
    }

    /// Only an explicitly typed missing path may create a folder; stale history stays an error.
    fn open_selected(&mut self) -> Outcome {
        let Some((path, kind)) = self.view.get(self.sel) else { return Outcome::None };
        self.error = None;
        // that computer says so if it isn't there when the session starts
        if self.is_away() {
            return Outcome::Open(path.clone());
        }
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => Outcome::Open(path.clone()),
            Ok(_) => {
                self.error = Some("that path is a file; choose a folder".into());
                Outcome::None
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && *kind == Kind::Typed => {
                let request = uuid::Uuid::new_v4();
                self.pending = Some(request);
                Outcome::Create(path.clone(), request)
            }
            Err(error) => {
                self.error = Some(format!("couldn't open folder: {error}"));
                Outcome::None
            }
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> Outcome {
        if self.pending.is_some() {
            return if k.code == KeyCode::Esc { Outcome::Close } else { Outcome::None };
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let n = self.view.len();
        let before = self.sel;
        match k.code {
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.refresh();
            }
            KeyCode::Esc => return Outcome::Close,
            KeyCode::Enter => return self.open_selected(),
            KeyCode::Tab => self.tab_complete(),
            KeyCode::Down => self.sel = (self.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Up => self.sel = self.sel.saturating_sub(1),
            KeyCode::Char('n' | 'j') if ctrl => self.sel = (self.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Char('p' | 'k') if ctrl => self.sel = self.sel.saturating_sub(1),
            KeyCode::Char('u') if ctrl => {
                self.filter.clear();
                self.refresh();
            }
            KeyCode::Backspace => {
                self.filter.pop();
                self.refresh();
            }
            KeyCode::Char(c) if !ctrl => {
                self.filter.push(c);
                self.refresh();
            }
            _ => {}
        }
        if self.sel != before {
            self.error = None;
        }
        Outcome::None
    }
}

/// Matching quotes are wrappers used by Explorer and shells, not part of the path.
fn unquote_path(s: &str) -> &str {
    s.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        .or_else(|| s.strip_prefix('\'').and_then(|s| s.strip_suffix('\''))).unwrap_or(s)
}

/// "F:\code\br" → ("F:\code", "br"); "~/" → (home, ""); "F:" → ("F:\", "").
fn split_typed(s: &str) -> (PathBuf, String) {
    let b = s.as_bytes();
    if b.len() == 2 && b[1] == b':' {
        return (PathBuf::from(format!("{s}{MAIN_SEPARATOR}")), String::new());
    }
    match s.rfind(['/', '\\']) {
        Some(i) => {
            let head = &s[..=i];
            (expand(head), s[i + 1..].to_string())
        }
        None => (expand(s), String::new()),
    }
}

/// Folders in `parent` whose name starts with `partial` (case-insensitive), dot-folders only when asked for.
fn complete(parent: &Path, partial: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(parent) else { return vec![] };
    let want = partial.to_lowercase();
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let hidden = name.starts_with('.') || name.starts_with('$');
            (name.to_lowercase().starts_with(&want) && (!hidden || want.starts_with('.'))).then(|| e.path())
        })
        .collect();
    out.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    out.truncate(MAX_COMPLETIONS);
    out
}

/// `C:\Users\me\code` → `~\code` so completions stay short to type.
pub(crate) fn shorten_home(p: &Path) -> String {
    if let Some(h) = dirs::home_dir()
        && let Ok(rest) = p.strip_prefix(&h)
    {
        return if rest.as_os_str().is_empty() { "~".into() } else { format!("~{MAIN_SEPARATOR}{}", rest.display()) };
    }
    p.display().to_string()
}

/// Project search and path completion inside the session dialog.
pub fn draw_for_session(f: &mut Frame, screen: Rect, p: &mut FolderPicker, current: &Path, t: &Theme) {
    let mut hits = vec![];
    let inner = ui::popup(f, screen, 84, 22, "choose project", t);
    let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
    let mut spans = vec![Span::styled("› ", ui::bold_accent(t))];
    if p.filter.is_empty() {
        spans.push(Span::styled("find a project, or type a path (ctrl+v to paste)", muted(t)));
    } else {
        spans.push(Span::styled(p.filter.clone(), ui::bold()));
    }
    spans.push(Span::styled("▏", ui::accent(t)));
    ui::line(f, Rect { height: 1, ..inner }, spans);
    if let Some(error) = &p.error {
        ui::line(f, Rect { y: inner.y + 1, height: 1, ..inner }, vec![Span::styled(error, fg(t.danger))]);
    } else if p.pending.is_some() {
        ui::line(f, Rect { y: inner.y + 1, height: 1, ..inner }, vec![Span::styled("creating folder…", muted(t))]);
    }
    let rows = inner.height.saturating_sub(3) as usize;
    let view = p.view().to_vec();
    let start = p.sel.saturating_sub(rows.saturating_sub(1));
    for (k, (path, kind)) in view.iter().enumerate().skip(start).take(rows) {
        let y = inner.y + 2 + (k - start) as u16;
        let on = k == p.sel;
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string_lossy().to_string());
        let mut s = vec![if on { Span::styled("▌ ", ui::accent(t)) } else { Span::raw("  ") }];
        match kind {
            Kind::Typed if path.is_file() => s.push(Span::styled("file ", fg(t.danger))),
            Kind::Typed if !path.exists() => s.push(Span::styled("create ", fg(t.shine))),
            Kind::Typed => s.push(Span::styled("↳ ", fg(t.shine))),
            Kind::Completion => s.push(Span::styled("▸ ", muted(t))),
            Kind::Suggested => {}
        }
        s.push(Span::styled(format!("{name}  "), if on { ui::bold_accent(t) } else { ui::bold() }));
        if same_path(current, path) {
            s.push(Span::styled("current  ", fg(t.shine)));
        }
        s.push(Span::styled(crate::util::short_path(path.parent().unwrap_or(path), 60), muted(t)));
        ui::line(f, Rect { y, height: 1, ..inner }, s);
        hits.push((Rect { y, height: 1, ..inner }, k));
    }
    if view.is_empty() {
        ui::line(f, Rect { y: inner.y + 2, height: 1, ..inner }, vec![Span::styled("  nothing here — type a path (~/, C:\\, /…)", muted(t))]);
    }
    p.hits = hits;
    if p.pending.is_some() {
        ui::hint_line(f, inner, &[("esc", "cancel")], t);
    } else {
        let action = if p.view().get(p.sel).is_some_and(|(path, kind)| *kind == Kind::Typed && !path.exists()) {
            "create and use"
        } else { "use project" };
        ui::hint_line(f, inner, &[("⏎", action), ("ctrl+v", "paste path"), ("tab", "complete"), ("↑↓", "move"), ("esc", "cancel")], t);
    }
}

/// True for input that is clearly a path ("~/x", "C:\x", "/x", "./x").
pub fn looks_like_path(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('~') || s.starts_with('/') || s.starts_with('.') || s.starts_with('\\') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
}

/// The folder a copied path names (one line, maybe quoted, `~` expanded). Touches the disk: call it off the
/// UI thread.
pub fn clipboard_folder(text: Option<&str>) -> Result<PathBuf, String> {
    let s = unquote_path(text.unwrap_or_default().trim()).trim();
    if s.is_empty() {
        return Err("nothing on the clipboard · copy a folder's path first".into());
    }
    if s.contains(['\r', '\n']) {
        return Err("the clipboard holds more than one line · copy just the folder's path".into());
    }
    let dir = expand(s);
    if dir.is_dir() {
        Ok(dir)
    } else if dir.exists() {
        Err(format!("{s} is a file, not a folder"))
    } else {
        Err(format!("no folder at {s}"))
    }
}

/// Expand a leading `~`.
pub fn expand(s: &str) -> PathBuf {
    match s.strip_prefix('~') {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(s),
    }
}

/// Deduplicate, keeping the first occurrence (case-insensitive on Windows).
pub fn dedup(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![];
    for p in paths {
        if !out.iter().any(|o| same_path(o, &p)) {
            out.push(p);
        }
    }
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) { a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase() } else { a == b }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(p: &mut FolderPicker, code: KeyCode) -> Outcome {
        p.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn filter_suggestions_and_open() {
        let root = tempfile::tempdir().unwrap();
        let bro = root.path().join("bro");
        let justgains = root.path().join("justgains");
        std::fs::create_dir(&bro).unwrap();
        std::fs::create_dir(&justgains).unwrap();
        let mut p = FolderPicker::new(vec![bro, justgains.clone()]);
        for c in "just".chars() {
            key(&mut p, KeyCode::Char(c));
        }
        assert!(matches!(key(&mut p, KeyCode::Enter), Outcome::Open(ref x) if *x == justgains));
        assert!(looks_like_path("C:\\x") && !looks_like_path("bro"));
        assert_eq!(dedup(vec![PathBuf::from("/a"), PathBuf::from("/b"), PathBuf::from("/a")]), vec![PathBuf::from("/a"), PathBuf::from("/b")]);
    }

    #[test]
    fn copied_paths_accept_quotes_spaces_and_replace_a_search() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("project with spaces 日本語");
        std::fs::create_dir(&dir).unwrap();
        for quote in ['"', '\''] {
            let copied = format!("{quote}{}{quote}", dir.display());
            let mut p = FolderPicker::new(vec![]);
            p.paste("old search");
            p.paste(&format!("  {copied}\r\n"));
            assert_eq!(p.filter, dir.to_string_lossy());
            assert!(matches!(key(&mut p, KeyCode::Enter), Outcome::Open(path) if path == dir));

            // Some terminal hosts deliver pasted content as individual key events.
            let mut p = FolderPicker::new(vec![]);
            for c in copied.chars() {
                key(&mut p, KeyCode::Char(c));
            }
            assert!(matches!(key(&mut p, KeyCode::Enter), Outcome::Open(path) if path == dir));
        }
    }

    #[test]
    fn stale_suggestions_are_not_recreated() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("deleted project");
        let mut p = FolderPicker::new(vec![missing.clone()]);
        assert!(matches!(key(&mut p, KeyCode::Enter), Outcome::None));
        assert!(p.error.is_some());
        assert!(!missing.exists());
        p.paste(&format!("{}{MAIN_SEPARATOR}", missing.display()));
        assert!(matches!(key(&mut p, KeyCode::Enter), Outcome::Create(path, _) if path == missing));
        assert!(p.pending.is_some(), "an explicit path, including a trailing separator, can create the folder");
        assert!(matches!(key(&mut p, KeyCode::Enter), Outcome::None), "only one creation request at a time");
        assert!(matches!(key(&mut p, KeyCode::Esc), Outcome::Close));
    }

    #[test]
    fn typed_paths_autocomplete_and_tab_descends() {
        let root = tempfile::tempdir().unwrap();
        for d in ["alpha", "Alpine", "beta", ".hidden"] {
            std::fs::create_dir_all(root.path().join(d).join("inner")).unwrap();
        }
        std::fs::write(root.path().join("alfile.txt"), "x").unwrap();
        let mut p = FolderPicker::new(vec![]);
        p.paste(&format!("{}{MAIN_SEPARATOR}al", root.path().display()));
        let names: Vec<String> = p.view().iter().filter(|(_, k)| *k == Kind::Completion).map(|(p, _)| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, ["alpha", "Alpine"], "case-insensitive prefix, folders only");
        // tab completes to the first folder and lists what's inside
        key(&mut p, KeyCode::Tab);
        assert!(p.filter.ends_with(&format!("alpha{MAIN_SEPARATOR}")), "{}", p.filter);
        assert!(p.view().iter().any(|(q, k)| *k == Kind::Completion && q.ends_with("inner")));
        // hidden folders only when asked for
        p.filter.clear();
        p.paste(&format!("{}{MAIN_SEPARATOR}", root.path().display()));
        assert!(!p.view().iter().any(|(q, _)| q.ends_with(".hidden")));
        p.paste(".");
        assert!(p.view().iter().any(|(q, _)| q.ends_with(".hidden")));
        // Enter opens the typed / selected folder
        p.filter.clear();
        p.paste(&root.path().join("beta").display().to_string());
        assert!(matches!(key(&mut p, KeyCode::Enter), Outcome::Open(ref x) if x.ends_with("beta")));
    }

    #[test]
    fn clipboard_folder_opens_only_an_existing_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("copied project");
        std::fs::create_dir(&dir).unwrap();
        let file = root.path().join("notes.txt");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(clipboard_folder(Some(&format!("\"{}\"\r\n", dir.display()))), Ok(dir.clone()));
        assert_eq!(clipboard_folder(Some(&format!("  {}  ", dir.display()))), Ok(dir.clone()));
        assert!(clipboard_folder(Some(&file.display().to_string())).unwrap_err().contains("is a file"));
        assert!(clipboard_folder(Some(&root.path().join("missing").display().to_string())).unwrap_err().starts_with("no folder at"));
        assert!(clipboard_folder(Some(&format!("{}\n{}", dir.display(), dir.display()))).is_err());
        assert!(clipboard_folder(Some("   ")).is_err());
        assert!(clipboard_folder(None).is_err());
    }
}
