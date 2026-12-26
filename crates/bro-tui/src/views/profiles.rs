//! Profiles view: every Claude, ChatGPT and Gemini account bro can use, with its sign-in. Adding one happens on
//! this page: pick what it is, name it (or take the name offered), and the browser opens on the sign-in; the page
//! waits, then shows whose account came back ([`crate::services::sign_in`]). Also signing in again, starting a
//! session, and removing one with a confirmation that names the exact directory.

/// Drawn by the desktop app (`bro gui`).
#[cfg(feature = "gui")]
pub(crate) mod gui;
#[cfg(test)]
mod tests;

use crate::alerts::Kind;
use crate::pane::{Action, Cx, Event, Pane, Place};
use crate::panes::term::{Meta, Spawn, Term};
use crate::services::sign_in::{Phase, SignIn, Who};
use crate::ui::{self, fg, muted};
use bro_core::Harness;
use bro_core::profiles::{Profile, ProfileKind, suggest_name, tidy_name, valid_name};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::Span,
};
use std::sync::mpsc::{Receiver, TryRecvError};

/// Where Google hands out Gemini API keys.
const KEY_PAGE: &str = "https://aistudio.google.com/apikey";
/// Shown before the Google sign-in opens.
const GOOGLE_RISK: &str = "This is the Google sign-in Antigravity CLI uses. Google's terms only cover its own apps, and using it in other tools can get an account restricted. Pick an account you're fine taking that risk with.";
const OTHER_ACCOUNT: &str = "Browser on the wrong account? Open the link in a private window.";

/// What's being filled in for a new profile, or a new key for one.
#[derive(Clone)]
struct Form {
    kind: ProfileKind,
    /// empty: the name offered
    name: String,
    /// a Gemini key; empty: the key already on this computer
    key: String,
    /// the keyboard is in the name (a Gemini form has both)
    on_name: bool,
    /// a new key for a profile that's there
    existing: bool,
}

enum Mode {
    List,
    Add(Form),
    /// what connecting Google means, before its page opens
    Google,
    /// the browser has it; `code`: what's typed of the code its page gave
    SignIn { who: Who, flow: SignIn, code: String },
    Failed { who: Who, why: String },
    /// `same_as`: another profile already on that account
    Done { profile: Profile, same_as: Option<String> },
    /// confirm removing this profile
    Confirm(Profile),
}

enum Pending {
    Key(Form, Receiver<Result<Profile, String>>),
    /// make the profile, then sign in to it in a terminal tab
    Terminal(Who, Receiver<Result<Profile, String>>),
    Remove(String, Receiver<Result<(), String>>),
}

/// Everything a key or a click does here.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Do {
    Add(ProfileKind),
    Google,
    Start,
    SignIn,
    EditKey,
    Remove,
    Reload,
    /// the open card's main button
    Go,
    /// its other one
    Back,
    Copy,
    Open,
    Terminal,
    KeyPage,
    /// put the keyboard in the name (true) or the key
    Field(bool),
}

#[derive(Clone, Copy)]
enum Hit {
    Do(Do),
    Row(usize),
}

/// The profiles pane.
pub struct ProfilesView {
    sel: usize,
    mode: Mode,
    scroll: usize,
    rows: usize,
    hits: Vec<(Rect, Hit)>,
    pending: Option<Pending>,
    selected_id: Option<String>,
    error: Option<String>,
    /// while naming a new profile: its agent CLI isn't installed (looked up once, when the card opened)
    missing: Option<Harness>,
    /// a Gemini key is already on this computer (looked up once, too)
    key_here: bool,
    /// a sign-in to start as soon as the page is up
    start: Option<Who>,
    /// what to look up when the page is up (a page opened straight on its form)
    look: bool,
}

impl Default for ProfilesView {
    fn default() -> Self {
        ProfilesView { sel: 0, mode: Mode::List, scroll: 0, rows: 1, hits: vec![], pending: None, selected_id: None, error: None, missing: None, key_here: false, start: None, look: false }
    }
}

/// "Claude", "ChatGPT", "Gemini": what people call the account.
fn service(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::ClaudeLocal | ProfileKind::ClaudeAccount => "Claude",
        ProfileKind::CodexLocal | ProfileKind::CodexProfile => "ChatGPT",
        ProfileKind::GeminiApi => "Gemini",
        ProfileKind::GeminiSubscription => "Google",
    }
}

fn who_service(who: &Who) -> &'static str {
    match who {
        Who::New(kind, _) => service(*kind),
        Who::Again(p) => service(p.kind),
        Who::Google => "Google",
    }
}

fn family(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::CodexProfile => "codex",
        ProfileKind::GeminiApi => "gemini",
        _ => "claude",
    }
}

/// Whose account it is, and its plan: "me@example.com · Max".
fn account_line(p: &Profile) -> String {
    let plan = if p.is_gemini_api() { None } else { crate::services::sign_in::plan_word(p) };
    let who = p.email.clone().or_else(|| p.is_gemini_api().then(|| "API key".into()));
    [who, plan].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

fn status_line(p: &Profile) -> String {
    let line = account_line(p);
    match (p.authenticated, line.is_empty()) {
        (false, _) if p.is_gemini_api() => "No key".into(),
        (false, _) => "Not signed in".into(),
        (true, true) => "Signed in".into(),
        (true, false) => line,
    }
}

impl ProfilesView {
    pub fn new() -> ProfilesView {
        ProfilesView::default()
    }

    /// Open straight on the card for a new profile of this kind (setup's "add a login").
    pub fn adding(kind: ProfileKind) -> ProfilesView {
        let mut v = ProfilesView { look: true, ..Default::default() };
        v.form(kind);
        v
    }

    /// Open on this profile's sign-in (setup's machine logins).
    pub fn signing_in(profile: Profile) -> ProfilesView {
        ProfilesView { selected_id: Some(profile.id.clone()), start: Some(Who::Again(Box::new(profile))), ..Default::default() }
    }

    /// Open on connecting a Google AI plan.
    pub fn google() -> ProfilesView {
        ProfilesView { mode: Mode::Google, ..Default::default() }
    }

    pub(crate) fn editing_key(profile: &Profile) -> Self {
        let form = Form { kind: ProfileKind::GeminiApi, name: profile.name.clone(), key: String::new(), on_name: false, existing: true };
        Self { selected_id: Some(profile.id.clone()), mode: Mode::Add(form), look: true, ..Self::default() }
    }

    fn form(&mut self, kind: ProfileKind) {
        self.error = None;
        self.mode = Mode::Add(Form { kind, name: String::new(), key: String::new(), on_name: kind != ProfileKind::GeminiApi, existing: false });
    }

    /// What the open form needs to know about this computer.
    fn look_up(&mut self, cx: &Cx) {
        self.look = false;
        let Mode::Add(form) = &self.mode else { return };
        let harness = if form.kind == ProfileKind::CodexProfile { Harness::Codex } else { Harness::Claude };
        let gemini = form.kind == ProfileKind::GeminiApi;
        self.missing = (!gemini && !cx.svc.is_demo() && bro_core::agent_install::installed(harness).is_none()).then_some(harness);
        self.key_here = gemini && cx.svc.gemini_key_here();
    }

    /// The name the open form ends up with.
    fn name_of(&self, form: &Form, cx: &Cx) -> String {
        let typed = form.name.trim_end_matches('-');
        if !typed.is_empty() {
            return typed.to_string();
        }
        cx.svc.state().profiles.ready().map_or_else(|| "account-2".into(), |all| suggest_name(form.kind, all))
    }

    /// The profile already called that.
    fn taken(&self, form: &Form, cx: &Cx) -> Option<Profile> {
        let id = format!("{}:{}", family(form.kind), self.name_of(form, cx));
        cx.svc.state().profiles.ready()?.iter().find(|p| p.id.eq_ignore_ascii_case(&id)).cloned()
    }

    /// Why the open form can't go ahead yet with what's typed.
    fn problem(&self, form: &Form, cx: &Cx) -> Option<String> {
        if form.existing {
            return None;
        }
        let name = self.name_of(form, cx);
        if name.eq_ignore_ascii_case("local") {
            return Some("\u{201c}local\u{201d} is this computer's own sign-in. Try another name.".into());
        }
        // one that was added and never signed in to: this signs in to it
        if let Some(p) = self.taken(form, cx).filter(|p| p.authenticated || form.kind == ProfileKind::GeminiApi) {
            return Some(format!("You already have {}. Try another name.", p.id));
        }
        (!valid_name(&name)).then(|| "That name can't be used for a folder. Try another.".into())
    }

    fn selected(&self, cx: &Cx) -> Option<Profile> {
        cx.svc.state().profiles.ready().and_then(|ps| {
            self.selected_id.as_ref().and_then(|id| ps.iter().find(|p| &p.id == id)).or_else(|| ps.get(self.sel)).cloned()
        })
    }

    fn button(&mut self, f: &mut Frame, area: Rect, text: &str, act: Do, cx: &Cx) {
        ui::line(f, area, vec![Span::styled(text.to_string(), ui::bold_accent(cx.theme).bg(cx.theme.frame))]);
        self.hits.push((area, Hit::Do(act)));
    }

    fn sync_selection(&mut self, profiles: &[Profile]) {
        if let Some(i) = self.selected_id.as_ref().and_then(|id| profiles.iter().position(|p| &p.id == id)) {
            self.sel = i;
        }
        self.sel = self.sel.min(profiles.len().saturating_sub(1));
        self.selected_id = profiles.get(self.sel).map(|p| p.id.clone());
        self.scroll = self.scroll.min(self.sel);
        if self.sel >= self.scroll + self.rows {
            self.scroll = self.sel.saturating_sub(self.rows.saturating_sub(1));
        }
    }

    /// Start a sign-in: the browser opens and this page waits. Over SSH there's no browser here to open, so the
    /// agent's own login runs in a tab and shows its link.
    fn begin(&mut self, who: Who, cx: &mut Cx) {
        self.error = None;
        if crate::over_ssh() && !cx.svc.is_demo() {
            return self.in_terminal(who, cx);
        }
        let flow = cx.svc.sign_in(who.clone(), cx.waker());
        self.mode = Mode::SignIn { who, flow, code: String::new() };
    }

    /// The same sign-in in a terminal tab, for anything the page can't do (another way to sign in, a proxy).
    fn in_terminal(&mut self, who: Who, cx: &mut Cx) {
        self.mode = Mode::List;
        match &who {
            Who::Again(p) => open_login(p, cx),
            Who::Google => cx.act(Action::Open(Box::new(super::quick_install::bro_term(cx.svc, bro_core::util::home_dir(), "sign in · gemini", &["gemini", "login", "--wait"])), Place::Tab)),
            Who::New(kind, name) => {
                let rx = cx.svc.create_profile(*kind, name.clone());
                self.pending = Some(Pending::Terminal(who, rx));
            }
        }
    }

    /// A new session on this profile, ready to go in the launcher.
    fn start_session(p: &Profile, cx: &mut Cx) {
        cx.act(Action::LaunchUsage(if p.is_codex() { Harness::Codex } else { Harness::Claude }, Some(p.id.clone())));
    }

    /// What `d` does in the state the page is in; nothing when it isn't on offer.
    fn run(&mut self, d: Do, cx: &mut Cx) {
        if self.pending.is_some() {
            return;
        }
        match (d, std::mem::replace(&mut self.mode, Mode::List)) {
            // ---- the list
            (Do::Add(kind), Mode::List) => {
                self.form(kind);
                self.look_up(cx);
            }
            (Do::Google, Mode::List) => self.mode = Mode::Google,
            (Do::Reload, Mode::List) => {
                cx.svc.refresh_data();
                cx.toast(Kind::Info, "reloading profiles…");
            }
            (Do::Start | Do::SignIn | Do::EditKey | Do::Remove, Mode::List) => {
                let Some(p) = self.selected(cx) else { return };
                match d {
                    Do::Start if p.authenticated => Self::start_session(&p, cx),
                    Do::Remove if p.is_local() => cx.toast(Kind::Info, "this computer's own sign-ins (~/.claude, ~/.codex) aren't removed by bro"),
                    Do::Remove => self.mode = Mode::Confirm(p),
                    _ if p.is_gemini_subscription() => self.mode = Mode::Google,
                    // the key found on this computer is changed where it's kept
                    _ if p.is_gemini_api() && p.is_local() => {}
                    _ if p.is_gemini_api() => {
                        let form = Form { kind: ProfileKind::GeminiApi, name: p.name, key: String::new(), on_name: false, existing: true };
                        self.error = None;
                        self.mode = Mode::Add(form);
                        self.look_up(cx);
                    }
                    Do::EditKey => {}
                    _ => self.begin(Who::Again(Box::new(p)), cx),
                }
            }

            // ---- a new profile, or a new key
            (Do::Go, Mode::Add(form)) => {
                self.error = self.problem(&form, cx);
                if self.error.is_some() {
                    self.mode = Mode::Add(form);
                } else if form.kind == ProfileKind::GeminiApi {
                    if form.key.trim().is_empty() && !self.key_here {
                        self.error = Some("Paste a key first.".into());
                        self.mode = Mode::Add(Form { on_name: false, ..form });
                        return;
                    }
                    let rx = cx.svc.save_gemini_profile(self.name_of(&form, cx), form.key.clone(), form.existing);
                    self.pending = Some(Pending::Key(form, rx));
                } else {
                    let who = match self.taken(&form, cx) {
                        Some(p) => Who::Again(Box::new(p)),
                        None => Who::New(form.kind, self.name_of(&form, cx)),
                    };
                    self.begin(who, cx);
                }
            }
            (Do::Field(on_name), Mode::Add(form)) => {
                let both = form.kind == ProfileKind::GeminiApi && !form.existing;
                self.mode = Mode::Add(Form { on_name: if both { on_name } else { form.on_name }, ..form });
            }
            (Do::KeyPage, mode @ Mode::Add(_)) => {
                let _ = cx.tx.send(Event::OpenLink(KEY_PAGE.into()));
                self.mode = mode;
            }

            // ---- signing in
            (Do::Go, Mode::Google) => self.begin(Who::Google, cx),
            (Do::Go, Mode::SignIn { who, flow, code }) => {
                let wanted = matches!(flow.phase(), Phase::Browser(link) if link.gives_code) && !code.trim().is_empty();
                if wanted {
                    flow.send_code(code.clone());
                }
                self.mode = Mode::SignIn { who, flow, code };
            }
            (Do::Copy | Do::Open, Mode::SignIn { who, flow, code }) => {
                if let Phase::Browser(link) = flow.phase() {
                    if d == Do::Copy {
                        crate::clip::copy(&link.url);
                        cx.toast(Kind::Info, "link copied");
                    } else {
                        std::thread::spawn(move || crate::services::sign_in::open_page(&link.url));
                    }
                }
                self.mode = Mode::SignIn { who, flow, code };
            }
            (Do::Go, Mode::Failed { who, .. }) => self.begin(who, cx),
            (Do::Terminal, Mode::Failed { who, .. } | Mode::SignIn { who, .. }) => self.in_terminal(who, cx),
            // the wrong account came back: sign the same profile in again
            (Do::Go, Mode::Done { profile, same_as: Some(_) }) => self.begin(Who::Again(Box::new(profile)), cx),
            (Do::Go, Mode::Done { profile, .. }) => Self::start_session(&profile, cx),

            // ---- removing
            (Do::Go, Mode::Confirm(p)) => {
                let rx = cx.svc.remove_profile(p.id.clone());
                self.pending = Some(Pending::Remove(p.id, rx));
            }
            // back to the list (a sign-in under way stops with its card)
            (Do::Back, _) => self.error = None,
            (_, mode) => self.mode = mode,
        }
    }

    /// What Enter does to the selected profile.
    fn main_act(p: &Profile) -> Do {
        if p.authenticated { Do::Start } else { Do::SignIn }
    }

    /// Typed or pasted text goes to the open card's field. False: it has none.
    fn type_in(&mut self, text: &str) -> bool {
        match &mut self.mode {
            Mode::Add(form) if form.on_name => form.name = tidy_name(&format!("{}{text}", form.name)),
            Mode::Add(form) => form.key.extend(text.chars().filter(|c| !c.is_control() && !c.is_whitespace()).take(512usize.saturating_sub(form.key.len()))),
            Mode::SignIn { flow, code, .. } if matches!(flow.phase(), Phase::Browser(link) if link.gives_code) => {
                code.extend(text.chars().filter(|c| !c.is_control() && !c.is_whitespace()).take(2048usize.saturating_sub(code.len())));
            }
            _ => return false,
        }
        self.error = None;
        true
    }

    fn backspace(&mut self) {
        match &mut self.mode {
            Mode::Add(form) if form.on_name => drop(form.name.pop()),
            Mode::Add(form) => drop(form.key.pop()),
            Mode::SignIn { code, .. } => drop(code.pop()),
            _ => return,
        }
        self.error = None;
    }

    /// Start what the page was opened for, and take in how far a sign-in got.
    fn step(&mut self, cx: &mut Cx) {
        if self.look {
            self.look_up(cx);
        }
        if let Some(who) = self.start.take() {
            self.begin(who, cx);
        }
        let Mode::SignIn { who, flow, .. } = &self.mode else { return };
        match flow.phase() {
            Phase::Done { profile, same_as } => {
                self.selected_id = Some(profile.id.clone());
                if !cx.focused {
                    let as_who = profile.email.as_deref().map(|e| format!(" as {e}")).unwrap_or_default();
                    cx.toast(Kind::Info, format!("{} signed in{as_who}", profile.id));
                }
                self.mode = Mode::Done { profile: *profile, same_as };
            }
            Phase::Failed(why) => self.mode = Mode::Failed { who: who.clone(), why },
            _ => {}
        }
    }
}

/// Login tabs are labelled `login · <profile id>`; closing one reads the profiles again.
pub const LOGIN_LABEL: &str = "login · ";

/// Open a profile's interactive login in a new terminal tab and watch it until it reads signed in. When its
/// agent CLI isn't installed, open the installer instead: logging in runs that CLI.
pub fn open_login(p: &Profile, cx: &mut Cx) {
    if p.is_gemini() {
        cx.act(Action::LaunchUsage(Harness::Claude, Some(p.id.clone())));
        return;
    }
    let harness = if p.is_codex() { Harness::Codex } else { Harness::Claude };
    if !cx.svc.is_demo() && bro_core::agent_install::installed(harness).is_none() {
        let name = bro_core::agent_install::display_name(harness);
        cx.toast(Kind::Info, format!("{name} isn't installed yet: installing it. Then log in to {} (l in profiles).", p.id));
        let cwd = std::env::current_dir().unwrap_or_default();
        cx.act(Action::Open(Box::new(super::quick_install::install_term(cx.svc, cwd, &[harness.label()])), Place::Tab));
        return;
    }
    match cx.svc.login_command(p) {
        Ok(c) => {
            let meta = Meta {
                sid: uuid::Uuid::new_v4().to_string(),
                harness: Some(harness),
                profile: Some(p.id.clone()),
                store: None,
                model: None,
                label: format!("{LOGIN_LABEL}{}", p.id),
                name: None,
                renamed: false,
                project: cx.svc.project_for(&c.cwd),
                cwd: c.cwd.clone(),
                started: std::time::Instant::now(),
                route_id: None,
                cleanup: vec![],
                orchestrator: false,
            };
            let term = Term::new(meta, Spawn { program: c.program, args: c.args, env: c.env, env_remove: c.env_remove }, cx.svc.clone());
            cx.act(Action::Open(Box::new(term), Place::Tab));
            cx.svc.watch_login(p.id.clone());
        }
        Err(e) => cx.toast(Kind::Error, e),
    }
}

fn profile_note(p: &Profile) -> &'static str {
    if p.is_gemini_subscription() { "Connected Google AI subscription. Use Google sign-in to switch accounts." }
    else if p.is_gemini_api() {
        if p.is_local() { "Uses the detected Gemini key. Manage this key at its source." } else { "Remove deletes this profile and its saved key. Usage history stays on this computer." }
    } else if p.is_local() { "This computer's own sign-in. Bro uses it and never removes it." } else { "Remove deletes this profile's login, settings and saved sessions." }
}

impl Pane for ProfilesView {
    fn title(&self) -> String {
        "profiles".into()
    }
    fn icon(&self) -> &'static str {
        "account"
    }
    fn view(&self) -> Option<&'static str> {
        Some("profiles")
    }
    fn render(&mut self, f: &mut Frame, area: Rect, cx: &mut Cx) {
        self.step(cx);
        self.hits.clear();
        let t = cx.theme;
        if area.height < 8 || area.width < 30 {
            ui::line(f, area, vec![Span::styled("Enlarge this pane to manage profiles", muted(t))]);
            return;
        }
        let selected = self.selected(cx);
        let enter = if selected.as_ref().is_some_and(|p| p.authenticated) { "start session" } else { "sign in" };
        let area = ui::hint_line(f, area, &[("↑↓", "select"), ("enter", enter), ("del", "remove"), ("r", "reload")], t);
        ui::line(f, Rect { height: 1, ..area }, vec![Span::styled(" Profiles", ui::bold_accent(t)), Span::styled(" · Claude, Codex and Gemini", muted(t))]);
        let modal = !matches!(self.mode, Mode::List) || self.pending.is_some();
        if !modal {
            let add = [
                (" + Claude (a) ", Do::Add(ProfileKind::ClaudeAccount)),
                (" + ChatGPT (c) ", Do::Add(ProfileKind::CodexProfile)),
                (" + Google AI (s) ", Do::Google),
                (" + Gemini key (g) ", Do::Add(ProfileKind::GeminiApi)),
            ];
            self.buttons(f, Rect { y: area.y + 1, height: 1, ..area }, &add, cx);
            if let Some(p) = &selected {
                let mut acts = vec![];
                if p.authenticated {
                    acts.push((" Start session (enter) ", Do::Start));
                }
                match () {
                    _ if p.is_gemini_api() && p.is_local() => {}
                    _ if p.is_gemini_api() => acts.push((" New key (e) ", Do::EditKey)),
                    _ => acts.push((if p.authenticated { " Sign in again (l) " } else { " Sign in (l) " }, Do::SignIn)),
                }
                if !p.is_local() {
                    acts.push((" Remove (d) ", Do::Remove));
                }
                self.buttons(f, Rect { y: area.y + 2, height: 1, ..area }, &acts, cx);
            }
        }
        // copied out: what's drawn below reads the state again
        let (profiles, why) = {
            let st = cx.svc.state();
            (st.profiles.ready().cloned(), st.profiles.why())
        };
        let Some(profiles) = &profiles else {
            ui::line(f, Rect { y: area.y + 3, height: 1, ..area }, vec![Span::styled(why, muted(t))]);
            return;
        };
        self.rows = area.height.saturating_sub(6).max(1) as usize;
        self.sync_selection(profiles);
        for (row, (i, p)) in profiles.iter().enumerate().skip(self.scroll).take(self.rows).enumerate() {
            let r = Rect { y: area.y + 3 + row as u16, height: 1, ..area };
            let brand = ui::harness_color(Some(if p.is_codex() { Harness::Codex } else { Harness::Claude }), t);
            let local = if p.is_local() { " · this computer" } else { "" };
            let text = format!("{} {} · {}{}", if i == self.sel { "▌" } else { " " }, p.id, status_line(p), local);
            ui::line(f, r, vec![Span::styled(ui::fit(&text, r.width as usize), if i == self.sel { fg(brand).add_modifier(Modifier::BOLD).bg(t.frame) } else { Style::default() })]);
            if !modal { self.hits.push((r, Hit::Row(i))); }
        }
        let at = |n: u16| Rect { y: area.bottom().saturating_sub(3) + n, height: 1, ..area };
        let say = |f: &mut Frame, n: u16, text: String, style: Style| ui::line(f, at(n), vec![Span::styled(ui::fit(&format!(" {text}"), area.width as usize), style)]);
        if let Some(p) = &self.pending {
            say(f, 0, if matches!(p, Pending::Key(..)) { "Checking the key…" } else { "Saving…" }.into(), muted(t));
            return;
        }
        let mut buttons: Vec<(&'static str, Do)> = vec![];
        match &self.mode {
            Mode::List => {
                if let Some(p) = profiles.get(self.sel) {
                    say(f, 0, crate::util::short_path(&p.dir, area.width as usize), muted(t));
                    say(f, 1, profile_note(p).into(), muted(t));
                }
            }
            Mode::Add(form) => {
                let name = if form.name.is_empty() { format!("▏{}", suggest_name(form.kind, profiles)) } else { format!("{}▏", form.name) };
                let key = "•".repeat(form.key.chars().count().min(48));
                let what = match form.kind {
                    ProfileKind::GeminiApi if form.existing => format!("Gemini API key for {}: {key}▏", form.name),
                    ProfileKind::GeminiApi if form.on_name => format!("Gemini API key: {key}   Name: {name}"),
                    ProfileKind::GeminiApi => format!("Gemini API key: {key}▏   Name: {}", name.replace('▏', "")),
                    kind => format!("New {} account, name: {name}", service(kind)),
                };
                say(f, 0, what, ui::bold_accent(t));
                let problem = self.error.clone().or_else(|| self.problem(form, cx));
                let quiet = match self.missing {
                    Some(h) => format!("{} isn't installed yet. Bro installs it, then signs you in.", bro_core::agent_install::display_name(h)),
                    None if form.kind != ProfileKind::GeminiApi => "Your browser opens on the sign-in.".into(),
                    None if self.key_here => "Leave the key empty to use the one already on this computer.".into(),
                    None => String::new(),
                };
                say(f, 1, problem.clone().unwrap_or(quiet), if problem.is_some() { fg(t.danger) } else { muted(t) });
                buttons.push(if form.kind == ProfileKind::GeminiApi { (" Save key (enter) ", Do::Go) } else { (" Sign in (enter) ", Do::Go) });
                if form.kind == ProfileKind::GeminiApi {
                    buttons.push((" Get a key ", Do::KeyPage));
                    if !form.existing {
                        buttons.push((if form.on_name { " Key (tab) " } else { " Name (tab) " }, Do::Field(!form.on_name)));
                    }
                }
                buttons.push((" Cancel (esc) ", Do::Back));
            }
            Mode::Google => {
                let wrapped = wrap(GOOGLE_RISK, area.width.saturating_sub(2) as usize);
                // up from the buttons, over the list: all of it has to be readable
                let top = at(2).y.saturating_sub(wrapped.len() as u16);
                for (i, line) in wrapped.into_iter().enumerate() {
                    let r = Rect { y: top + i as u16, height: 1, ..area };
                    f.render_widget(ratatui::widgets::Clear, r);
                    ui::line(f, r, vec![Span::styled(format!(" {line}"), fg(t.inline))]);
                }
                buttons.extend([(" Open Google sign-in (enter) ", Do::Go), (" Cancel (esc) ", Do::Back)]);
            }
            Mode::SignIn { who, flow, code } => {
                let phase = flow.phase();
                say(f, 0, format!("{} · {}", who.id(), waiting(&phase)), ui::bold_accent(t));
                match phase {
                    Phase::Browser(link) if link.gives_code => {
                        say(f, 1, format!("Code from the page: {}▏", tail(code, 24)), fg(t.inline));
                        buttons.extend([(" Continue (enter) ", Do::Go), (" Copy link ", Do::Copy), (" Open ", Do::Open)]);
                    }
                    Phase::Browser(_) => {
                        say(f, 1, OTHER_ACCOUNT.into(), muted(t));
                        buttons.extend([(" Copy link (c) ", Do::Copy), (" Open again (o) ", Do::Open)]);
                    }
                    _ => {}
                }
                buttons.push((" Cancel (esc) ", Do::Back));
            }
            Mode::Failed { who, why } => {
                say(f, 0, format!("Couldn't sign in to {}", who_service(who)), fg(t.danger).add_modifier(Modifier::BOLD));
                say(f, 1, why.clone(), muted(t));
                buttons.extend([(" Try again (enter) ", Do::Go), (" Use a terminal (t) ", Do::Terminal), (" Close (esc) ", Do::Back)]);
            }
            Mode::Done { profile, same_as: Some(other) } => {
                say(f, 0, "That account is already here".into(), fg(t.inline).add_modifier(Modifier::BOLD));
                say(f, 1, twins(profile, other), muted(t));
                buttons.extend([(" Use a different account (enter) ", Do::Go), (" Keep both (esc) ", Do::Back)]);
            }
            Mode::Done { profile, .. } => {
                say(f, 0, format!("✓ {} · {}", profile.id, status_line(profile)), fg(t.good).add_modifier(Modifier::BOLD));
                buttons.extend([(" Start a session (enter) ", Do::Go), (" Done (esc) ", Do::Back)]);
            }
            Mode::Confirm(p) => {
                say(f, 0, format!("Remove {}? {}", p.id, profile_note(p)), fg(t.danger));
                say(f, 1, p.dir.display().to_string(), muted(t));
                buttons.extend([(" Remove (y) ", Do::Go), (" Cancel (esc) ", Do::Back)]);
            }
        }
        self.buttons(f, at(2), &buttons, cx);
    }

    fn key(&mut self, key: KeyEvent, cx: &mut Cx) -> bool {
        if self.pending.is_some() { return true; }
        let plain = !key.modifiers.contains(KeyModifiers::CONTROL);
        if !matches!(self.mode, Mode::List) {
            // letters belong to the card's field when it has one
            match key.code {
                KeyCode::Backspace => {
                    self.backspace();
                    return true;
                }
                KeyCode::Char(c) if plain && self.type_in(c.encode_utf8(&mut [0; 4])) => return true,
                _ => {}
            }
            let act = match (key.code, &self.mode) {
                (KeyCode::Esc, _) => Do::Back,
                // removing takes its own key
                (KeyCode::Enter, Mode::Confirm(_)) => return true,
                (KeyCode::Char('y' | 'Y'), Mode::Confirm(_)) => Do::Go,
                (_, Mode::Confirm(_)) => {
                    cx.toast(Kind::Info, "kept it");
                    Do::Back
                }
                (KeyCode::Enter, _) => Do::Go,
                (KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down, Mode::Add(form)) => Do::Field(!form.on_name),
                (KeyCode::Char('c'), Mode::SignIn { .. }) => Do::Copy,
                (KeyCode::Char('o'), Mode::SignIn { .. }) if plain => Do::Open,
                (KeyCode::Char('t'), Mode::Failed { .. }) if plain => Do::Terminal,
                _ => return true,
            };
            self.run(act, cx);
            return true;
        }
        let profiles = cx.svc.state().profiles.ready().cloned().unwrap_or_default();
        self.sync_selection(&profiles);
        let n = profiles.len();
        let act = match key.code {
            KeyCode::Char('a') => Some(Do::Add(ProfileKind::ClaudeAccount)),
            KeyCode::Char('c') => Some(Do::Add(ProfileKind::CodexProfile)),
            KeyCode::Char('g') => Some(Do::Add(ProfileKind::GeminiApi)),
            KeyCode::Char('s') => Some(Do::Google),
            KeyCode::Char('e') => Some(Do::EditKey),
            KeyCode::Char('r') => Some(Do::Reload),
            KeyCode::Char('l') => Some(Do::SignIn),
            KeyCode::Char('d') | KeyCode::Delete => Some(Do::Remove),
            KeyCode::Enter => profiles.get(self.sel).map(Self::main_act),
            _ => None,
        };
        if let Some(act) = act {
            self.run(act, cx);
            return true;
        }
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.sel = (self.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Char('k') | KeyCode::Up => self.sel = self.sel.saturating_sub(1),
            KeyCode::Home => self.sel = 0,
            KeyCode::End => self.sel = n.saturating_sub(1),
            KeyCode::PageDown => self.sel = (self.sel + self.rows).min(n.saturating_sub(1)),
            KeyCode::PageUp => self.sel = self.sel.saturating_sub(self.rows),
            _ => return false,
        }
        self.selected_id = profiles.get(self.sel).map(|p| p.id.clone());
        true
    }

    fn paste(&mut self, text: &str, _cx: &mut Cx) {
        if self.pending.is_none() {
            self.type_in(text.trim());
        }
    }

    fn mouse(&mut self, ev: MouseEvent, _area: Rect, cx: &mut Cx) {
        if self.pending.is_some() { return; }
        if matches!(self.mode, Mode::List) {
            match ev.kind {
                MouseEventKind::ScrollDown => { self.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), cx); return; }
                MouseEventKind::ScrollUp => { self.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), cx); return; }
                _ => {}
            }
        }
        if ev.kind != MouseEventKind::Down(MouseButton::Left) { return; }
        let hit = self.hits.iter().find(|(r, _)| r.contains((ev.column, ev.row).into())).map(|(_, h)| *h);
        match hit {
            Some(Hit::Do(act)) => self.run(act, cx),
            Some(Hit::Row(i)) => self.select(i, cx),
            None => {}
        }
    }

    fn tick_every(&self) -> Option<std::time::Duration> {
        let soon = self.pending.is_some() || self.start.is_some() || self.look || matches!(self.mode, Mode::SignIn { .. });
        soon.then(|| std::time::Duration::from_millis(50))
    }

    fn poll(&mut self, cx: &mut Cx) {
        self.step(cx);
        let Some(pending) = self.pending.take() else { return };
        match pending {
            Pending::Key(form, rx) => match rx.try_recv() {
                Ok(Ok(profile)) => {
                    self.selected_id = Some(profile.id.clone());
                    self.mode = Mode::Done { profile, same_as: None };
                }
                Ok(Err(e)) => {
                    self.error = Some(e);
                    self.mode = Mode::Add(Form { key: String::new(), on_name: false, ..form });
                }
                Err(TryRecvError::Empty) => self.pending = Some(Pending::Key(form, rx)),
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("The key couldn't be saved. Try again.".into());
                    self.mode = Mode::Add(form);
                }
            },
            Pending::Terminal(who, rx) => match rx.try_recv() {
                Ok(Ok(p)) => {
                    self.selected_id = Some(p.id.clone());
                    open_login(&p, cx);
                }
                Ok(Err(why)) => self.mode = Mode::Failed { who, why },
                Err(TryRecvError::Empty) => self.pending = Some(Pending::Terminal(who, rx)),
                Err(TryRecvError::Disconnected) => self.mode = Mode::Failed { who, why: "The profile couldn't be made.".into() },
            },
            Pending::Remove(id, rx) => match rx.try_recv() {
                Ok(Ok(())) => { self.selected_id = None; cx.toast(Kind::Info, format!("Removed {id}")); }
                Ok(Err(e)) => cx.toast(Kind::Error, e),
                Err(TryRecvError::Empty) => self.pending = Some(Pending::Remove(id, rx)),
                Err(TryRecvError::Disconnected) => cx.toast(Kind::Error, "Could not remove the profile. Try again."),
            },
        }
    }
}

impl ProfilesView {
    fn select(&mut self, i: usize, cx: &Cx) {
        if matches!(self.mode, Mode::List) {
            self.sel = i;
            self.selected_id = cx.svc.state().profiles.ready().and_then(|ps| ps.get(i).map(|p| p.id.clone()));
        }
    }

    /// As many of `items` as fit, side by side.
    fn buttons(&mut self, f: &mut Frame, area: Rect, items: &[(&'static str, Do)], cx: &Cx) {
        let mut x = area.x;
        for (text, act) in items {
            let w = text.chars().count() as u16;
            if x + w > area.right() {
                break;
            }
            self.button(f, Rect { x, width: w, ..area }, text, *act, cx);
            x += w + 1;
        }
    }
}

/// What a sign-in is waiting for.
fn waiting(phase: &Phase) -> String {
    match phase {
        Phase::Installing(h) => format!("Installing {}…", bro_core::agent_install::display_name(*h)),
        Phase::Browser(_) => "Finish in your browser".into(),
        Phase::Checking | Phase::Done { .. } => "Signed in, getting your account…".into(),
        Phase::Starting | Phase::Failed(_) => "Opening your browser…".into(),
    }
}

/// Two profiles, one account.
fn twins(p: &Profile, other: &str) -> String {
    let who = p.email.as_deref().unwrap_or("the same account");
    format!("{} and {other} are both {who}, so they share one usage limit.", p.id)
}

/// The end of a long value, for a field that can't scroll.
fn tail(text: &str, n: usize) -> String {
    let len = text.chars().count();
    if len <= n { text.into() } else { format!("…{}", text.chars().skip(len - n + 1).collect::<String>()) }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = vec![];
    for word in text.split(' ') {
        match lines.last_mut() {
            Some(l) if l.chars().count() + 1 + word.chars().count() <= width => {
                l.push(' ');
                l.push_str(word);
            }
            _ => lines.push(word.into()),
        }
    }
    lines
}
