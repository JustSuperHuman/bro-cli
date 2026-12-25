//! Opening the computer switcher and doing what's chosen in it.

use super::{App, Overlay};
use crate::keymap::Act;
use crate::switcher::{self, Outcome, Row, Switcher};
use bro_core::jsh::accounts;
use crossterm::event::{KeyEvent, KeyEventKind};
use std::sync::OnceLock;
use std::sync::atomic::Ordering;

/// This Bro shows another computer in its own window; the terminal UI uses the browser.
pub(crate) fn in_window() -> bool {
    #[cfg(test)]
    if tests::IN_WINDOW.get() {
        return true;
    }
    crate::fonts::GUI.load(Ordering::Relaxed)
}

/// This computer's own name, for when no account lists it.
pub(crate) fn this_computer() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(bro_core::jsh::device_name)
}

impl App {
    /// This computer as the switcher names it, and its system.
    pub(crate) fn here(&self) -> (String, String) {
        let st = self.svc.home().state();
        let listed = st.visit.accounts.iter().flat_map(|a| &a.places).find(|p| p.here).map(|p| (p.name.clone(), p.system.clone()));
        let system = match std::env::consts::OS {
            "windows" => "Windows",
            "macos" => "macOS",
            _ => "Linux",
        };
        listed.unwrap_or_else(|| (this_computer().to_string(), system.to_string()))
    }

    /// There may be other computers to switch to.
    pub(crate) fn has_computers(&self) -> bool {
        let st = self.svc.home().state();
        st.jsh.signed_in || !st.visit.accounts.is_empty()
    }

    pub(crate) fn open_switcher(&mut self) {
        self.svc.refresh_places(false);
        self.overlay = Overlay::Computers(Box::<Switcher>::default());
    }

    pub(crate) fn switcher_rows(&self) -> Vec<Row> {
        switcher::rows(&self.svc.home().state().visit, &accounts::adding(), this_computer())
    }

    pub(super) fn switcher_key(&mut self, k: KeyEvent) {
        if k.kind == KeyEventKind::Release {
            return;
        }
        // the key that opened it closes it again
        if self.keymap.direct(&k) == Some(Act::SwitchComputer) {
            self.overlay = Overlay::None;
            return;
        }
        let rows = self.switcher_rows();
        let Overlay::Computers(s) = &mut self.overlay else { return };
        let o = s.key(k, &rows);
        self.switcher_outcome(o);
    }

    pub(crate) fn switcher_outcome(&mut self, o: Outcome) {
        match o {
            Outcome::None => {}
            Outcome::Close => self.overlay = Overlay::None,
            Outcome::Here => {
                self.overlay = Overlay::None;
                self.svc.come_back();
            }
            Outcome::Go(place) => {
                self.overlay = Overlay::None;
                // already there: just back to it
                if !(in_window() && self.svc.home().state().visit.at.open(&place)) {
                    self.svc.go_to(place, !in_window());
                }
            }
            Outcome::Add => self.svc.add_account(),
            Outcome::Approve => {
                if let Some(p) = accounts::adding().pending {
                    let _ = crate::panes::links::open(&p.verification_uri_complete);
                }
            }
            Outcome::StopAdding => accounts::cancel(),
            Outcome::Remove(id) => self.svc.remove_account(&id),
            Outcome::Refresh => self.svc.refresh_places(true),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::services::visit::{AccountPlaces, At, Place};
    use crossterm::event::{KeyCode, KeyModifiers};
    use std::cell::Cell;

    thread_local! {
        /// This test's app shows other computers in its window.
        pub(crate) static IN_WINDOW: Cell<bool> = const { Cell::new(false) };
    }

    /// `app` signed in to an account with one other computer that can be opened, `other`.
    pub(crate) fn with_computers(app: &App) -> Place {
        let place = |id: &str, name: &str, here: bool| Place { account: "org".into(), account_name: "Studio".into(), id: id.into(), name: name.into(), system: "Windows".into(), here, blocked: None };
        app.svc.update(|st| {
            st.visit.checked = true;
            st.visit.accounts = vec![AccountPlaces { id: "org".into(), name: "Studio".into(), main: true, places: vec![place("here", "Desk", true), place("other", "Laptop", false)], failure: None }];
        });
        place("other", "Laptop", false)
    }

    fn app() -> App {
        crate::testkit::isolate();
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = crate::services::Services::offline(crate::services::fallback_settings(), tx.clone());
        App::new(svc, tx, crate::app::Opts { demo: true, fixed_demo: true, load_recents: false })
    }

    #[test]
    fn its_key_opens_it_and_a_number_goes_there_and_back() {
        let mut app = app();
        let other = with_computers(&app);
        let key = |app: &mut App, code, m| app.handle(crate::pane::Event::Input(crossterm::event::Event::Key(KeyEvent::new(code, m))));
        let open = (KeyCode::Char('C'), KeyModifiers::ALT | KeyModifiers::SHIFT);
        key(&mut app, open.0, open.1);
        assert!(matches!(app.overlay, Overlay::Computers(_)));
        // the same key, or esc, leaves it
        key(&mut app, open.0, open.1);
        assert!(!app.overlay.is_open());
        key(&mut app, open.0, open.1);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(!app.overlay.is_open() && matches!(app.svc.state().visit.at, At::Here));
        key(&mut app, open.0, open.1);
        key(&mut app, KeyCode::Char('2'), KeyModifiers::NONE);
        assert!(!app.overlay.is_open());
        assert_eq!(app.svc.state().visit.at.place(), Some(&other));
        key(&mut app, open.0, open.1);
        key(&mut app, KeyCode::Char('1'), KeyModifiers::NONE);
        assert!(matches!(app.svc.state().visit.at, At::Here));
    }
}
