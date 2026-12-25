//! Switching to another computer: which computers there are on every account signed in to here, and the one being
//! worked in now. Everything crosses the internet, so it all runs on background threads and lands in
//! [`VisitState`]; the switcher and the window only read it.
//!
//! Going somewhere is [`Services::go_to`]: the bridge crate reaches that computer's Bro through its account. The
//! desktop app then works in it as its own ([`bro_bridge::link`], `crate::app::far`); the terminal UI opens it in
//! the browser ([`bro_bridge::Visit`]). Sessions here keep running all the while.

use super::Services;
use crate::alerts::Kind;
use crate::pane::Event;
use crate::panes::far::Computer;
use bro_core::jsh::accounts::{self, Added, SignIn};
use bro_core::justconnect::{self as jc, health};
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// The list is read again when the switcher opens on one older than this, and every so often while it is open.
const STALE: Duration = Duration::from_secs(10);

/// A computer to switch to.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// The account it's on ("": the one Bro is signed in to).
    pub account: String,
    pub account_name: String,
    pub id: String,
    pub name: String,
    /// "Windows", "macOS", "Linux"
    pub system: String,
    /// The computer this Bro runs on.
    pub here: bool,
    /// Why it can't be opened now, in a few words.
    pub blocked: Option<String>,
}

/// One account and its computers.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AccountPlaces {
    pub id: String,
    pub name: String,
    /// The account Bro itself is signed in to (its sign-in is managed in Settings, not here).
    pub main: bool,
    pub places: Vec<Place>,
    /// Why its computers couldn't be read this time (`places` is then what was read before).
    pub failure: Option<String>,
}

/// How a computer is open here.
#[derive(Clone, Debug)]
pub enum Way {
    /// In this window, as its own sessions and projects.
    Window(Arc<Computer>),
    /// In the browser, through a door on this computer.
    Browser(Arc<bro_bridge::Visit>),
}

/// Where this window is.
#[derive(Clone, Debug, Default)]
pub enum At {
    #[default]
    Here,
    /// On the way: its Bro is being woken and asked.
    Opening { place: Place, since: Instant },
    There { place: Place, way: Way },
    Failed { place: Place, why: String },
}

impl At {
    pub fn place(&self) -> Option<&Place> {
        match self {
            At::Here => None,
            At::Opening { place, .. } | At::There { place, .. } | At::Failed { place, .. } => Some(place),
        }
    }

    /// `place` is where it is already.
    pub fn open(&self, place: &Place) -> bool {
        matches!(self, At::There { place: at, .. } if at.id == place.id && at.account == place.account)
    }
}

#[derive(Clone, Debug, Default)]
pub struct VisitState {
    /// False until the first look has come back.
    pub checked: bool,
    pub loading: Option<Instant>,
    pub looked: Option<Instant>,
    pub accounts: Vec<AccountPlaces>,
    pub at: At,
    /// Computers this window still has a line to, by (account, id): going back to one is instant.
    pub(crate) lines: Vec<(String, String, Weak<Computer>)>,
    /// Counts the times someone went somewhere, so a slow answer for a computer they've moved on from is dropped.
    pub(crate) turn: u64,
}

impl VisitState {
    /// The line to `place`, if it's still open.
    fn line(&self, place: &Place) -> Option<Arc<Computer>> {
        self.lines.iter().find(|(account, id, _)| *id == place.id && *account == place.account)?.2.upgrade()
    }

    pub(crate) fn keep_line(&mut self, place: &Place, on: &Arc<Computer>) {
        self.lines.retain(|(account, id, line)| line.strong_count() > 0 && !(*id == place.id && *account == place.account));
        self.lines.push((place.account.clone(), place.id.clone(), Arc::downgrade(on)));
    }
}

fn system(platform: &str) -> &str {
    match platform {
        "windows" => "Windows",
        "darwin" => "macOS",
        "linux" => "Linux",
        other => other,
    }
}

/// One account's computers from the server's list: the ones that can be opened first, then by name.
pub(crate) fn places(answer: &Value, account: &str, account_name: &str, here: &str, now_ms: i64) -> Vec<Place> {
    let mut list: Vec<Place> = answer["computers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let id = c["id"].as_str().filter(|id| jc::valid_id(id))?.to_string();
            let here = id == here;
            let health = health::of_computer(c, None, now_ms, env!("CARGO_PKG_VERSION"));
            let blocked = if here {
                None
            } else if !health.ready() {
                Some(health.detail)
            } else if c["relay"] == false {
                Some("needs a newer Bro".into())
            } else {
                None
            };
            Some(Place {
                account: account.into(),
                account_name: account_name.into(),
                name: c["name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or("Computer").into(),
                system: system(c["platform"].as_str().unwrap_or_default()).into(),
                here,
                blocked,
                id,
            })
        })
        .collect();
    list.sort_by_key(|p| (p.blocked.is_some(), p.name.to_lowercase()));
    list
}

/// Read one account's computers; what was read before stays when it can't be.
fn read(sign_in: &SignIn, here: &str, before: Option<&AccountPlaces>) -> AccountPlaces {
    let (id, name) = (sign_in.id().to_string(), sign_in.name().to_string());
    let answer = jc::trusted(sign_in.stored.clone()).and_then(|stored| jc::call_with(&stored, "GET", "/computers", json!({})));
    let (list, failure) = match answer {
        Ok(answer) => (places(&answer, &id, &name, here, bro_core::util::now_ms()), None),
        Err(e) if jc::refused(&e).is_some_and(|r| r.status == 401) => (vec![], Some("Signed out. Add this account again to open its computers.".into())),
        Err(e) => (before.map(|b| b.places.clone()).unwrap_or_default(), Some(health::of_failure(&e, None).headline)),
    };
    AccountPlaces { id, name, main: sign_in.main, places: list, failure }
}

impl Services {
    /// Read every account's computers again, unless that was done a moment ago (`now`: do it anyway).
    pub fn refresh_places(&self, now: bool) {
        if self.is_away() {
            return self.home().refresh_places(now);
        }
        if self.is_demo() {
            return;
        }
        let before = {
            let mut st = self.inner.state.write();
            let v = &mut st.visit;
            if v.loading.is_some() || !now && v.looked.is_some_and(|at| at.elapsed() < STALE) {
                return;
            }
            v.loading = Some(Instant::now());
            v.accounts.clone()
        };
        let svc = self.clone();
        std::thread::spawn(move || {
            let (sign_ins, here) = (accounts::all(), jc::load().computer_id);
            let read: Vec<AccountPlaces> = std::thread::scope(|scope| {
                let each: Vec<_> = sign_ins.iter().map(|s| (s, scope.spawn(|| read(s, &here, before.iter().find(|b| b.id == s.id()))))).collect();
                each.into_iter().map(|(s, t)| t.join().unwrap_or_else(|_| AccountPlaces { id: s.id().into(), name: s.name().into(), main: s.main, ..Default::default() })).collect()
            });
            svc.update(|st| {
                let v = &mut st.visit;
                (v.checked, v.loading, v.looked, v.accounts) = (true, None, Some(Instant::now()), read);
            });
        });
    }

    /// Switch to `place`. `in_browser`: this Bro has no window to show it in.
    pub fn go_to(&self, place: Place, in_browser: bool) {
        if self.is_away() {
            return self.home().go_to(place, in_browser);
        }
        if place.here {
            return self.come_back();
        }
        let turn = {
            let mut st = self.inner.state.write();
            st.visit.turn += 1;
            if !in_browser && let Some(on) = st.visit.line(&place) {
                st.visit.at = At::There { place, way: Way::Window(on) };
                drop(st);
                return self.wake();
            }
            st.visit.at = At::Opening { place: place.clone(), since: Instant::now() };
            st.visit.turn
        };
        self.wake();
        if self.is_demo() {
            return;
        }
        let svc = self.clone();
        std::thread::spawn(move || {
            let sign_in = if place.account.is_empty() { accounts::all().into_iter().find(|s| s.main) } else { accounts::find(&place.account) };
            let opened = sign_in
                .ok_or_else(|| anyhow::anyhow!("Bro is signed out of {}. Sign in again to open its computers.", if place.account_name.is_empty() { "your account" } else { &place.account_name }))
                .and_then(|s| {
                    Ok(if in_browser {
                        Way::Browser(Arc::new(bro_bridge::Visit::open(&s.stored, &place.id)?))
                    } else {
                        Way::Window(Arc::new(Computer::new(&place.name, bro_bridge::link::Link::open(&s.stored, &place.id)?)))
                    })
                });
            {
                let mut st = svc.inner.state.write();
                if st.visit.turn != turn {
                    return;
                }
                st.visit.at = match opened {
                    Ok(way) => {
                        if let Way::Window(on) = &way {
                            st.visit.keep_line(&place, on);
                        }
                        At::There { place, way }
                    }
                    Err(e) => {
                        let why = if jc::refused(&e).is_none() && health::explains(&e) { health::of_failure(&e, Some(&place.name)).headline } else { format!("{e:#}") };
                        if in_browser {
                            svc.send(Event::Toast(Kind::Error, why.clone()));
                        }
                        At::Failed { place, why }
                    }
                };
            }
            if in_browser {
                svc.show_in_browser();
            }
            svc.wake();
        });
    }

    /// Open the computer being visited in the browser.
    pub fn show_in_browser(&self) {
        let At::There { place, way: Way::Browser(visit), .. } = self.state().visit.at.clone() else { return };
        let svc = self.clone();
        std::thread::spawn(move || {
            svc.send(match crate::panes::links::open(&visit.url(&place.name, false)) {
                Ok(()) => Event::Toast(Kind::Info, format!("{} is open in your browser.", place.name)),
                Err(e) => Event::Toast(Kind::Error, format!("{} is ready, but the browser didn’t open: {e}", place.name)),
            });
        });
    }

    /// Switch to a computer on the account Bro is signed in to, by its id.
    pub fn open_computer(&self, id: &str, in_browser: bool) {
        if self.is_away() {
            return self.home().open_computer(id, in_browser);
        }
        let place = {
            let st = self.state();
            let listed = st.visit.accounts.iter().filter(|a| a.main).flat_map(|a| &a.places).find(|p| p.id == id).cloned();
            listed.or_else(|| {
                let x = st.computers.list.iter().find(|x| x.id == id)?;
                Some(Place { account: String::new(), account_name: String::new(), id: x.id.clone(), name: x.name.clone(), system: x.system.clone(), here: x.here, blocked: None })
            })
        };
        if let Some(place) = place {
            self.go_to(place, in_browser);
        }
    }

    /// Back to this computer.
    pub fn come_back(&self) {
        if self.is_away() {
            return self.home().come_back();
        }
        self.update(|st| {
            st.visit.turn += 1;
            st.visit.at = At::Here;
        });
    }

    /// The sign-in changed (`accounts`: the ones there are now): a computer on an account that's gone is left, and
    /// the list is read again when it's next looked at.
    pub(super) fn accounts_changed(&self) {
        self.keep_to(&accounts::all().iter().map(|s| (s.id().to_string(), s.main)).collect::<Vec<_>>());
    }

    fn keep_to(&self, accounts: &[(String, bool)]) {
        let gone = {
            let mut st = self.inner.state.write();
            st.visit.looked = None;
            st.visit.at.place().is_some_and(|p| !accounts.iter().any(|(id, main)| *id == p.account || p.account.is_empty() && *main))
        };
        if gone {
            self.come_back();
        }
    }

    /// Ask to be let in to another account: its approval page opens in the browser, and its computers join the
    /// list once it's approved there.
    pub fn add_account(&self) {
        if self.is_away() {
            return self.home().add_account();
        }
        if self.is_demo() {
            return;
        }
        let svc = self.clone();
        std::thread::spawn(move || {
            let done = svc.clone();
            let asked = accounts::add(move || {
                match accounts::adding().added {
                    Some(Added::New(name)) => done.send(Event::Toast(Kind::Info, format!("{name} added."))),
                    Some(Added::Already(name)) => done.send(Event::Toast(Kind::Info, format!("Bro was already signed in to {name}. To add another account, choose it on the approval page."))),
                    None => {}
                }
                done.refresh_places(true);
                done.wake();
            });
            svc.wake();
            match asked {
                Ok(p) => {
                    let _ = crate::panes::links::open(&p.verification_uri_complete);
                }
                Err(e) => svc.send(Event::Toast(Kind::Error, format!("{e:#}"))),
            }
        });
    }

    /// Sign out of an account added here. Leaves its computer if that's where the window is.
    pub fn remove_account(&self, id: &str) {
        if self.is_away() {
            return self.home().remove_account(id);
        }
        if self.is_demo() {
            return;
        }
        if self.state().visit.at.place().is_some_and(|p| p.account == id) {
            self.come_back();
        }
        let (svc, id) = (self.clone(), id.to_string());
        std::thread::spawn(move || {
            let name = accounts::find(&id).map(|s| s.name().to_string()).unwrap_or_default();
            svc.send(match accounts::remove(&id) {
                Ok(true) => Event::Toast(Kind::Info, format!("Signed out of {name}.")),
                Ok(false) => Event::Toast(Kind::Error, format!("Signed out of {name} here, but Just Superhuman couldn’t be reached. Remove this computer under Account → Devices on console.justsuperhuman.com.")),
                Err(e) => Event::Toast(Kind::Error, format!("{e:#}")),
            });
            svc.refresh_places(true);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: &str = "0f6a3c1e-52b7-4c1d-9a5e-1d2f3a4b5c6d";

    #[test]
    fn computers_that_can_be_opened_come_first_and_the_others_say_why_not() {
        let now = 1_800_000_000_000i64;
        let row = |id: &str, name: &str, enabled: bool, online: bool, relay: bool| json!({"id":id,"name":name,"platform":"windows","enabled":enabled,"provisioned":true,"broOnline":online,"broLastSeen":now - 7_200_000,"broVersion":"2.1.62","relay":relay});
        let answer = json!({"computers":[
            row("e9d7c5b3-a1f0-4e2d-9c8b-7a6f5e4d3c2b", "Attic", false, false, true),
            row("c3e5a7b9-1d2f-4a6c-8e0b-2d4f6a8c0e1b", "Build box", true, false, true),
            row("7b1d9e42-8c3a-4f6b-b2d1-9e8f7a6b5c4d", "FRONT-DESK", true, true, true),
            row("5a1d9e42-8c3a-4f6b-b2d1-9e8f7a6b5c4d", "Old PC", true, true, false),
            row(HERE, "Studio", false, false, true),
            {"id":"../../etc","name":"Nope","enabled":true,"broOnline":true},
        ]});
        let list = places(&answer, "org", "Harbor Studio", HERE, now);
        let said: Vec<_> = list.iter().map(|p| (p.name.as_str(), p.here, p.blocked.as_deref())).collect();
        assert_eq!(said, [
            ("FRONT-DESK", false, None),
            ("Studio", true, None),
            ("Attic", false, Some("access turned off")),
            ("Build box", false, Some("closed · last open 2 hr ago")),
            ("Old PC", false, Some("needs a newer Bro")),
        ]);
        assert!(list.iter().all(|p| p.account == "org" && p.account_name == "Harbor Studio" && p.system == "Windows"));
    }

    #[test]
    fn going_somewhere_else_drops_the_answer_from_the_last_place() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let svc = Services::offline(Default::default(), tx);
        let place = |id: &str, here: bool| Place { account: "org".into(), account_name: "Org".into(), id: id.into(), name: id.into(), system: "Windows".into(), here, blocked: None };
        svc.go_to(place("a", false), false);
        let first = svc.state().visit.turn;
        svc.go_to(place("b", false), false);
        assert_ne!(svc.state().visit.turn, first);
        assert_eq!(svc.state().visit.at.place().unwrap().id, "b");
        // signing out of its account leaves it; signing out of another one doesn't
        svc.keep_to(&[("org".into(), false)]);
        assert_eq!(svc.state().visit.at.place().unwrap().id, "b");
        svc.keep_to(&[("other".into(), true)]);
        assert!(matches!(svc.state().visit.at, At::Here));
        svc.go_to(place("b", false), false);
        // picking this computer in the list is coming back
        svc.go_to(place("here", true), false);
        assert!(matches!(svc.state().visit.at, At::Here));
    }
}
