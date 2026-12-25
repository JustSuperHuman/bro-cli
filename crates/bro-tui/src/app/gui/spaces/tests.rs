//! Switching computers in the real desktop input paths, over a real link. No window or GPU.
use super::*;
use crate::app::far::tests::{There, until};
use crate::app::gui::actions::Action;
use crate::app::gui::visit::Do;
use crate::app::gui::{draw_all, layout, mouse};
use crate::app::overlays::Overlay;
use crate::app::switcher::tests::{IN_WINDOW, with_computers};
use crate::file_view::gui::tests::with_ui;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use winit::event::MouseButton;

fn frame(g: &mut Gui) {
    let (_, hits) = with_ui("graphite", 1080.0, 640.0, |ui| {
        draw_all(&mut g.app, ui, ui.screen, Some(false), &mut g.layout, &mut g.panes, &mut g.tui, &mut g.sidebar, &g.prefs, true, g.drag.as_ref(), false, &mut g.git, &mut g.media, &mut g.apps, &mut g.icons, 1.0);
    });
    g.hits = hits;
}

fn go(g: &mut Gui, at: At) {
    g.app.svc.home().update(|st| st.visit.at = at);
    follow(g);
    step(g);
    frame(g);
}

fn window() -> (Gui, Place) {
    IN_WINDOW.set(true);
    let mut g = Gui::new(layout::tests::workspace(), layout::tests::proxy());
    let other = with_computers(&g.app);
    frame(&mut g);
    (g, other)
}

#[test]
fn the_window_goes_there_and_back_with_everything_where_it_was() {
    let there = There::start();
    there.session("s1", None);
    let (mut g, other) = window();
    let first = g.app.focused().unwrap();
    g.app.focus.on = true;
    g.app.focus_paste(first, "draft");
    let mine: Vec<PaneId> = g.app.panes.keys().copied().collect();

    // the wordmark's line opens the switcher
    let p = g.hits.iter().find(|h| matches!(h.action, Action::Visit(Do::Switch))).expect("the computer's name").rect.center();
    mouse::pressed(&mut g, p, MouseButton::Left);
    assert!(matches!(g.app.overlay, Overlay::Computers(_)));
    g.app.overlay = Overlay::None;

    // on its way: an empty workspace of its own, in the same window
    go(&mut g, At::Opening { place: other.clone(), since: Instant::now() - Duration::from_secs(1) });
    assert!(g.app.is_away() && g.app.panes.is_empty() && g.layout.panes.is_empty());
    let on = there.computer();
    go(&mut g, At::There { place: other.clone(), way: Way::Window(on) });
    assert_eq!(g.app.panes.len(), 1);
    let far = g.app.focused().unwrap();
    assert!(!mine.contains(&far) && g.app.far_pane(far) && !g.layout.panes.is_empty(), "its session is drawn as any other");

    // typed there, it goes there; nothing here moves
    g.app.focus.on = false;
    for c in "dir".chars() {
        g.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    until("the keys to land there", || there.asked.lock().iter().filter(|l| l.starts_with("input s1 ")).count() >= 3);
    let home = g.spaces.home().expect("this computer's workspace is kept");
    assert_eq!(home.focus.drafts[&first].area.text(), "draft");
    assert_eq!(home.panes.len(), mine.len());
    assert!(!home.term_focused, "nobody is looking at a session here");

    // the list counts what waits for you on this computer, not on the one you're looking at
    let here = home.live_infos().iter().filter(|l| crate::sidebar::needs_you(l)).count();
    assert!(here > 0, "one of this computer's sessions asks something");
    g.app.open_switcher();
    step(&mut g);
    frame(&mut g);
    assert_eq!(g.app.waiting_at_home, here);
    assert_eq!(g.app.live_infos().iter().filter(|l| crate::sidebar::needs_you(l)).count(), 0);
    g.app.overlay = Overlay::None;

    // what happens here meanwhile is heard here
    event(&mut g, 0, Event::Toast(crate::alerts::Kind::Info, "from home".into()));
    step(&mut g);
    assert!(g.app.toasts.items.iter().any(|t| t.text == "from home"), "said where you are");

    g.app.svc.come_back();
    follow(&mut g);
    frame(&mut g);
    assert!(!g.app.is_away() && g.app.focused() == Some(first) && g.app.panes.len() == mine.len());
    assert_eq!(g.app.focus.draft(first).area.text(), "draft");

    // and there again at once: it was kept
    let way = g.spaces.list[1].parked.as_ref().and_then(|p| p.app.svc.computer()).unwrap();
    go(&mut g, At::There { place: other, way: Way::Window(way) });
    assert_eq!(g.app.focused(), Some(far));
    close(&mut g);
    assert!(!g.app.is_away() && g.spaces.list.len() == 1);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!there.asked.lock().iter().any(|l| l.starts_with("kill")), "leaving ended a session");
    IN_WINDOW.set(false);
}

#[test]
fn a_computer_that_doesnt_answer_says_why_and_esc_goes_home() {
    let (mut g, other) = window();
    go(&mut g, At::Failed { place: other.clone(), why: "Bro isn’t connected on that computer.".into() });
    assert!(g.hits.iter().any(|h| matches!(h.action, Action::Visit(Do::Retry))), "it can be tried again");
    // nothing can be started on it, by a button or a key
    assert!(!g.hits.iter().any(|h| matches!(h.action, Action::Side(crate::app::SideHit::Launcher | crate::app::SideHit::Quick(_)))));
    for act in [crate::keymap::Act::NewSession, crate::keymap::Act::QuickAgent, crate::keymap::Act::NewShell] {
        g.app.run_act(act);
        assert!(!g.app.overlay.is_open() && g.app.panes.is_empty(), "{act:?}");
        assert!(g.app.toasts.items.last().is_some_and(|t| t.text == "Laptop isn’t connected yet"), "{act:?}");
    }
    g.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(g.app.svc.home().state().visit.at, At::Opening { .. }));
    g.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    follow(&mut g);
    step(&mut g);
    assert!(!g.app.is_away() && g.app.panes.len() == 5);
    assert_eq!(g.spaces.list.len(), 1, "it never answered: nothing to keep");
    IN_WINDOW.set(false);
}

#[test]
fn quitting_from_there_quits_this_computers_bro() {
    let there = There::start();
    there.session("s1", None);
    let (mut g, other) = window();
    let on = there.computer();
    go(&mut g, At::There { place: other, way: Way::Window(on) });
    g.app.quit = true;
    step(&mut g);
    assert!(!g.app.is_away(), "the question about running sessions is this computer's");
    assert!(g.app.quit || g.app.overlay.is_open());
    IN_WINDOW.set(false);
}
