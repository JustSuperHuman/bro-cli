//! A workspace on another computer, over a real link to a real bridge. The account server between them is a stand-in.
use super::*;
use bro_bridge::link::Link;
use bro_bridge::{Bridge, BridgeCommand, BridgeConfig, SessionMeta, StartOptions};
use parking_lot::Mutex;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::Receiver;

const COMPUTER: &str = "0eaa740a-6561-4d8a-b72c-44b8b610708f";

pub(crate) struct There {
    pub bridge: Bridge,
    /// What its Bro was asked to do to its sessions.
    pub asked: Arc<Mutex<Vec<String>>>,
    pub folder: tempfile::TempDir,
    stored: bro_core::jsh::Stored,
}

impl Drop for There {
    fn drop(&mut self) {
        self.bridge.shutdown();
    }
}

/// One request through the account: a ticket for the computer, or on to its bridge.
fn through(mut here: TcpStream, port: u16) -> std::io::Result<()> {
    let mut head = vec![];
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if here.read(&mut byte)? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let bridge = format!("/api/justconnect/v1/computers/{COMPUTER}/bridge");
    if head.contains("/relay ") {
        // (closing with the question half read resets the line under the answer)
        let sent = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|n| n.trim().parse::<usize>().ok())).unwrap_or(0);
        here.read_exact(&mut vec![0u8; sent])?;
        let said = json!({ "ticket": "t", "expiresAt": bro_core::util::now_ms() + 86_400_000, "path": bridge }).to_string();
        return write!(here, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}", said.len());
    }
    let mut head = head.replacen(&bridge, "", 1);
    if !head.to_lowercase().contains("upgrade: websocket") {
        head = head.replacen("\r\n", "\r\nConnection: close\r\n", 1);
    }
    let mut there = TcpStream::connect(("127.0.0.1", port))?;
    there.write_all(head.as_bytes())?;
    let (mut from, mut to) = (here.try_clone()?, there.try_clone()?);
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut from, &mut to);
        let _ = to.shutdown(std::net::Shutdown::Write);
    });
    std::io::copy(&mut there, &mut here)?;
    here.shutdown(std::net::Shutdown::Both)
}

impl There {
    pub(crate) fn start() -> There {
        crate::testkit::isolate();
        let folder = tempfile::tempdir().unwrap();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let heard = asked.clone();
        let on_command = move |command: BridgeCommand| {
            let line = match command {
                BridgeCommand::Input { id, data } => format!("input {id} {}", String::from_utf8_lossy(&data)),
                BridgeCommand::Kill { id } => format!("kill {id}"),
                BridgeCommand::Rename { id, title } => format!("rename {id} {title}"),
                _ => return,
            };
            heard.lock().push(line);
        };
        let config = BridgeConfig { port: 0, automatic_port: false, bind: "127.0.0.1".into(), data_root: folder.path().join("bridge"), web_interface: false };
        let bridge = Bridge::start_with(config, StartOptions { import_legacy_token: false }, Box::new(on_command)).unwrap();
        let port = bridge.status().port;
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", door.local_addr().unwrap());
        std::thread::spawn(move || {
            for here in door.incoming().flatten() {
                std::thread::spawn(move || through(here, port));
            }
        });
        There { bridge, asked, folder, stored: bro_core::jsh::Stored { token: "jsh_user_test".into(), origin, saved_at: 0 } }
    }

    pub(crate) fn session(&self, id: &str, agent: Option<&str>) {
        self.bridge.register(SessionMeta {
            id: id.into(), title: format!("{id} title"), shell: agent.unwrap_or("pwsh").into(), args: vec![], cwd: Some(self.folder.path().into()), project: None, pid: Some(42), cols: 100, rows: 30,
            agent: agent.map(Into::into), kind: None,
        });
    }

    pub(crate) fn computer(&self) -> Arc<Computer> {
        Arc::new(Computer::new("Laptop", Link::open(&self.stored, COMPUTER).unwrap()))
    }

    pub(crate) fn heard(&self, line: &str) -> bool {
        self.asked.lock().iter().any(|l| l == line)
    }
}

pub(crate) fn until(what: &str, mut done: impl FnMut() -> bool) {
    let by = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < by, "never happened: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn home() -> App {
    crate::testkit::isolate();
    let tx = std::sync::mpsc::channel().0;
    let svc = Services::offline(crate::services::fallback_settings(), tx.clone());
    App::new(svc, tx, super::super::Opts { demo: true, fixed_demo: true, load_recents: false })
}

/// A workspace on `there`, laid out.
fn away(there: &There) -> (App, App, Receiver<Event>) {
    let home = home();
    let (tx, rx) = std::sync::mpsc::channel();
    let place = crate::services::away::tests::place("laptop", "Laptop");
    let mut app = App::on_computer(&home, place, tx, 1_000_001);
    assert!(app.tabs.is_empty());
    app.arrive(there.computer());
    (home, app, rx)
}

fn turn(app: &mut App, rx: &Receiver<Event>) {
    while let Ok(ev) = rx.try_recv() {
        app.handle(ev);
    }
    app.after_events();
}

fn sids(app: &App) -> Vec<String> {
    let mut all: Vec<String> = app.panes.values().filter_map(|p| p.as_term_ref()).map(|t| t.meta.sid.clone()).collect();
    all.sort();
    all
}

#[test]
fn its_sessions_are_here_as_they_are_there_and_leaving_ends_none() {
    let there = There::start();
    there.session("s1", Some("claude"));
    there.session("s2", None);
    let (_home, mut app, rx) = away(&there);
    assert_eq!(sids(&app), ["s1", "s2"]);
    let s1 = app.term_id("s1").unwrap();
    assert!(s1 > 1_000_000 && app.far_pane(s1), "numbered apart from this computer's panes");
    // its agent is known there once it has drawn something, and here from then on
    app.start_now(s1);
    there.bridge.output("s1", b"\x1b[2J\x1b[HWelcome\r\n");
    until("its agent", || {
        turn(&mut app, &rx);
        app.panes[&s1].as_term_ref().is_some_and(|t| t.meta.harness == Some(Harness::Claude) && super::super::focus::focusable(t))
    });
    assert!(app.focused().is_some(), "something to look at");

    // one that starts there turns up without taking you off what you're on
    let on = app.focused();
    there.session("s3", None);
    until("the new one", || {
        turn(&mut app, &rx);
        sids(&app).len() == 3
    });
    assert_eq!(app.focused(), on);
    there.bridge.unregister("s3");
    until("the ended one going", || {
        turn(&mut app, &rx);
        sids(&app) == ["s1", "s2"]
    });

    // closing one here ends it there; that one alone
    let s2 = app.term_id("s2").unwrap();
    app.end_session(s2);
    until("s2 to be ended", || there.heard("kill s2"));
    turn(&mut app, &rx);
    assert_eq!(sids(&app), ["s1"], "it doesn't come back while it's ending");
    drop(app);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!there.heard("kill s1"), "leaving ended a session");
}

#[test]
fn typing_goes_to_the_session_there() {
    let there = There::start();
    there.session("s1", None);
    there.bridge.output("s1", b"ready> ");
    let (_home, mut app, rx) = away(&there);
    let id = app.term_id("s1").unwrap();
    app.start_now(id);
    until("its screen", || {
        turn(&mut app, &rx);
        app.panes.get_mut(&id).and_then(|p| p.as_term()).is_some_and(|t| t.try_live_screen_rows().is_some_and(|r| r.iter().any(|l| l.contains("ready>"))))
    });
    app.panes.get_mut(&id).and_then(|p| p.as_term()).unwrap().send(b"ls\r");
    until("the keys", || there.heard("input s1 ls\r"));
}

#[test]
fn a_message_never_answers_a_question_that_came_up_there_meanwhile() {
    use crate::panes::term::DeliveryState;
    let there = There::start();
    there.session("s1", Some("claude"));
    let (_home, mut app, rx) = away(&there);
    let id = app.term_id("s1").unwrap();
    app.start_now(id);
    there.bridge.output("s1", "\x1b[2J\x1b[HDo you want to proceed?\r\n❯ 1. Yes\r\n  2. No\r\n\r\nEnter to confirm · Esc to cancel".as_bytes());
    until("its agent", || {
        turn(&mut app, &rx);
        app.panes[&id].as_term_ref().is_some_and(|t| t.meta.harness == Some(Harness::Claude))
    });
    app.focus_send_text(id, "carry on with the tests");
    let state = |app: &App| app.focus.drafts[&id].sent[0].delivery.state();
    until("the answer", || {
        turn(&mut app, &rx);
        state(&app) != DeliveryState::Sending
    });
    assert_eq!(state(&app), DeliveryState::Failed("Answer the question first.".into()));
    assert!(!there.asked.lock().iter().any(|l| l.starts_with("input")), "nothing was typed: {:?}", there.asked.lock());
}

#[test]
fn what_only_works_here_is_neither_offered_nor_done_there() {
    let there = There::start();
    there.session("s1", Some("claude"));
    let (_home, mut app, _rx) = away(&there);
    let id = app.term_id("s1").unwrap();
    assert!(!app.supports_conversation_fork(id));
    for a in [Act::Git, Act::Continue, Act::Watchdog, Act::RestartServer, Act::CloseProject, Act::CreateSlop] {
        assert!(app.stays_home(a), "{a:?}");
        app.run_act(a);
        assert!(!app.overlay.is_open() && app.panes.len() == 1, "{a:?} did something");
    }
    for a in [Act::NewSession, Act::NewShell, Act::Close, Act::SwitchComputer, Act::Settings, Act::Themes, Act::Focus, Act::Quit] {
        assert!(!app.stays_home(a), "{a:?}");
    }
    assert!(app.menu_actions().iter().all(|(_, a)| !app.stays_home(*a)));
    app.open_palette("");
    let super::super::Overlay::Palette(p) = &app.overlay else { panic!() };
    assert!(p.items.iter().all(|i| !matches!(i.cmd, crate::palette::Cmd::Act(a) if app.stays_home(a))));
}

#[test]
fn a_new_session_is_asked_for_as_that_computer_can_start_it() {
    let there = There::start();
    let offer = |id: &str, label: &str, description: &str| TerminalProfile { id: id.into(), label: label.into(), shell: "claude".into(), args: vec![], group: String::new(), description: Some(description.into()), agent: Some("claude".into()), terminal_profile_guid: None };
    there.bridge.set_profiles(vec![offer("claude:work", "Claude · work", "Max 20x · ana@example.com")]);
    there.session("s1", None);
    let (_home, mut app, _rx) = away(&there);
    app.run_act(Act::NewSession);
    let super::super::Overlay::Launcher(l) = &mut app.overlay else { panic!("no launcher") };
    assert_eq!(l.away.as_ref().map(|a| a.on.name.as_str()), Some("Laptop"));
    assert!(l.offers(Harness::Claude) && !l.offers(Harness::Pi), "an agent it doesn't have can't be installed from here");
    l.set_tab(crate::launcher::SessionTab::Continue);
    assert_eq!(l.tab, crate::launcher::SessionTab::New);
    let spec = l.spec().expect("ready to launch");
    assert_eq!((spec.harness, profile_id(&spec).as_str(), spec.cwd.as_path()), (Harness::Claude, "claude:work", there.folder.path()));
}

#[test]
fn a_folder_is_looked_for_on_that_computer() {
    let there = There::start();
    there.session("s1", None);
    std::fs::create_dir_all(there.folder.path().join("claims-2026")).unwrap();
    let mut p = crate::folder::FolderPicker::new(vec![there.folder.path().into()]).on_computer(there.computer(), Arc::new(|| {}));
    let typed = there.folder.path().join("claims").to_string_lossy().into_owned();
    p.paste(&typed);
    let found = there.folder.path().join("claims-2026");
    until("the folder there", || {
        p.settle();
        p.view().iter().any(|(d, _)| *d == found)
    });
    assert_eq!(p.view()[0].0, PathBuf::from(&typed), "what's typed stays first");
}
