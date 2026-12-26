//! The profiles page over the demo's accounts: what each key and click does, and what shows at each step.

use super::*;
use crate::services::{Avail, Services, fallback_settings};
use bro_core::sign_in::Link;

struct Page {
    v: ProfilesView,
    svc: Services,
    theme: crate::theme::Theme,
    tx: std::sync::mpsc::Sender<Event>,
    rx: Receiver<Event>,
    actions: Vec<Action>,
}

impl Page {
    fn new(v: ProfilesView) -> Page {
        crate::testkit::isolate();
        let (tx, rx) = std::sync::mpsc::channel();
        let svc = Services::offline(fallback_settings(), tx.clone());
        Page { v, svc, theme: crate::theme::get(crate::theme::DEFAULT), tx, rx, actions: vec![] }
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut ProfilesView, &mut Cx) -> R) -> R {
        let mut cx = Cx { id: 7, theme: &self.theme, svc: &self.svc, tx: &self.tx, actions: &mut self.actions, focused: true };
        f(&mut self.v, &mut cx)
    }

    fn press(&mut self, code: KeyCode) {
        self.with(|v, cx| v.key(KeyEvent::new(code, KeyModifiers::NONE), cx));
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.press(KeyCode::Char(c));
        }
    }

    fn screen(&mut self, w: u16) -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 22)).unwrap();
        term.draw(|f| self.with(|v, cx| v.render(f, f.area(), cx))).unwrap();
        crate::testkit::dump(term.backend().buffer())
    }

    /// Where the sign-in under way got to, as its worker would say it.
    fn reach(&mut self, phase: Phase) {
        let Mode::SignIn { flow, .. } = &self.v.mode else { panic!("no sign-in under way") };
        flow.set(phase);
        self.with(|v, cx| v.poll(cx));
    }

    fn who(&self) -> String {
        match &self.v.mode {
            Mode::SignIn { who, .. } => format!("{}{}", if matches!(who, Who::New(..)) { "new " } else { "" }, who.id()),
            _ => "nobody".into(),
        }
    }

    fn profile(&self, id: &str) -> Profile {
        self.svc.state().profiles.ready().unwrap().iter().find(|p| p.id == id).unwrap().clone()
    }

    fn sign_out(&self, id: &str) {
        self.svc.update(|st| {
            let Avail::Ready(ps) = &mut st.profiles else { panic!() };
            let p = ps.iter_mut().find(|p| p.id == id).unwrap();
            (p.authenticated, p.email) = (false, None);
        });
    }
}

fn link(gives_code: bool) -> Phase {
    Phase::Browser(Link { url: "https://claude.ai/oauth/x".into(), gives_code })
}

#[test]
fn adding_an_account_takes_two_keys() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Char('a'));
    let s = p.screen(110);
    // the demo has claude:local, personal and work
    assert!(s.contains("New Claude account, name: ▏account-4") && s.contains("Your browser opens on the sign-in."), "{s}");
    p.press(KeyCode::Enter);
    assert_eq!(p.who(), "new claude:account-4", "the name offered will do");
    p.reach(link(false));
    let s = p.screen(110);
    assert!(s.contains("claude:account-4 · Finish in your browser") && s.contains("Copy link (c)") && s.contains("private window"), "{s}");

    let mut done = p.profile("claude:work");
    (done.id, done.name) = ("claude:account-4".into(), "account-4".into());
    p.reach(Phase::Done { profile: Box::new(done), same_as: None });
    let s = p.screen(110);
    assert!(s.contains("✓ claude:account-4 · me@work.example · ") && s.contains("Start a session (enter)"), "{s}");
    p.press(KeyCode::Enter);
    assert!(matches!(&p.actions[..], [Action::LaunchUsage(Harness::Claude, Some(id))] if id == "claude:account-4"));
    assert!(matches!(p.v.mode, Mode::List));
}

#[test]
fn a_name_is_made_usable_as_its_typed() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Char('c'));
    p.type_text("Acme Dental ");
    assert!(p.screen(110).contains("New ChatGPT account, name: Acme-Dental-▏"));
    p.press(KeyCode::Enter);
    assert_eq!(p.who(), "new codex:Acme-Dental");
}

#[test]
fn a_taken_name_says_so_before_enter_and_a_signed_out_one_is_signed_in() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Char('a'));
    p.type_text("Work");
    assert!(p.screen(110).contains("You already have claude:work."));
    p.press(KeyCode::Enter);
    assert_eq!(p.who(), "nobody");
    for _ in 0..4 {
        p.press(KeyCode::Backspace);
    }
    p.type_text("local");
    assert!(p.screen(110).contains("this computer's own sign-in"));

    p.press(KeyCode::Esc);
    p.sign_out("claude:work");
    p.press(KeyCode::Char('a'));
    p.type_text("work");
    assert!(!p.screen(110).contains("already have"));
    p.press(KeyCode::Enter);
    assert_eq!(p.who(), "claude:work", "the one that's there");
}

#[test]
fn enter_starts_a_session_or_signs_in() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Down);
    p.press(KeyCode::Enter);
    assert!(matches!(&p.actions[..], [Action::LaunchUsage(Harness::Claude, Some(id))] if id == "claude:personal"));
    p.press(KeyCode::Char('l'));
    assert_eq!(p.who(), "claude:personal", "l signs in again");
    p.press(KeyCode::Esc);
    p.sign_out("claude:personal");
    assert!(p.screen(110).contains("claude:personal · Not signed in"));
    p.press(KeyCode::Enter);
    assert_eq!((p.who().as_str(), p.actions.len()), ("claude:personal", 1));
}

#[test]
fn the_wrong_account_is_caught_and_tried_again_on_the_same_profile() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Char('a'));
    p.type_text("second");
    p.press(KeyCode::Enter);
    let mut twin = p.profile("claude:work");
    twin.id = "claude:second".into();
    p.reach(Phase::Done { profile: Box::new(twin), same_as: Some("claude:work".into()) });
    let s = p.screen(130);
    assert!(s.contains("That account is already here") && s.contains("claude:second and claude:work are both me@work.example"), "{s}");
    p.press(KeyCode::Enter);
    assert_eq!(p.who(), "claude:second", "not another new profile");
}

#[test]
fn a_failed_sign_in_says_why_and_tries_again() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Char('c'));
    p.press(KeyCode::Enter);
    p.reach(Phase::Failed("Port 1455 is in use".into()));
    let s = p.screen(110);
    assert!(s.contains("Couldn't sign in to ChatGPT") && s.contains("Port 1455 is in use") && s.contains("Use a terminal (t)"), "{s}");
    p.press(KeyCode::Enter);
    assert_eq!(p.who(), "new codex:account-3");
}

#[test]
fn a_page_code_is_typed_not_taken_as_keys() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Char('a'));
    p.press(KeyCode::Enter);
    p.reach(link(true));
    p.type_text("co");
    p.with(|v, cx| v.paste(" de#1 \n", cx));
    assert!(matches!(&p.v.mode, Mode::SignIn { code, .. } if code == "code#1"));
    assert!(p.screen(110).contains("Code from the page: code#1▏"));
    p.press(KeyCode::Esc);
    assert!(matches!(p.v.mode, Mode::List), "cancelled");
}

#[test]
fn google_says_what_it_means_first() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Char('s'));
    let s = p.screen(80);
    assert!(s.contains("can get an account") && s.contains("Open Google sign-in (enter)"), "{s}");
    p.press(KeyCode::Enter);
    assert_eq!(p.who(), "gemini-sub:local");
}

#[test]
fn a_gemini_key_needs_no_name_and_stays_hidden() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Char('g'));
    p.press(KeyCode::Enter);
    assert!(p.screen(110).contains("Paste a key first."));
    p.with(|v, cx| v.paste("AIza-secret", cx));
    let s = p.screen(110);
    assert!(s.contains("•••••••••••▏") && !s.contains("secret") && s.contains("Name: account-2"), "{s}");
    p.press(KeyCode::Tab);
    p.type_text("side project");
    assert!(matches!(&p.v.mode, Mode::Add(f) if f.name == "side-project" && f.key == "AIza-secret"));
    p.press(KeyCode::Enter);
    assert!(matches!(&p.v.pending, Some(Pending::Key(f, _)) if f.name == "side-project"));
    let _ = p.rx.try_recv();
}

#[test]
fn removing_still_asks_with_its_own_key() {
    let mut p = Page::new(ProfilesView::new());
    p.press(KeyCode::Char('d'));
    assert!(matches!(p.v.mode, Mode::List), "this computer's own sign-in stays");
    p.press(KeyCode::Down);
    p.press(KeyCode::Char('d'));
    p.press(KeyCode::Enter);
    assert!(matches!(&p.v.mode, Mode::Confirm(x) if x.id == "claude:personal"), "enter isn't yes");
    p.press(KeyCode::Char('n'));
    assert!(matches!(p.v.mode, Mode::List) && p.v.pending.is_none());
}

#[cfg(feature = "gui")]
#[test]
fn clicks_do_what_the_keys_do() {
    use bro_gfx::Point;
    let mut p = Page::new(ProfilesView::new());
    let click = |p: &mut Page, n| p.with(|v, cx| gui::click(v, n, Point::new(0.0, 0.0), KeyModifiers::NONE, 1, cx));
    click(&mut p, 2);
    assert!(matches!(&p.v.mode, Mode::Add(f) if f.kind == ProfileKind::CodexProfile));
    click(&mut p, 1001);
    assert!(matches!(p.v.mode, Mode::Add(_)), "the list behind a card takes no clicks");
    click(&mut p, 11);
    click(&mut p, 1001);
    assert_eq!(p.v.selected_id.as_deref(), Some("claude:personal"));
    p.sign_out("claude:work");
    click(&mut p, 100_002);
    assert_eq!(p.who(), "claude:work", "a row's own button signs that row in");
}
