//! Whole-app headless tests and HTML snapshots (saved to `crates/bro-tui/snapshots/`).

use super::*;
use crate::keymap::Act;
use crate::services::{Services, fallback_settings};
use crate::testkit;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

const W: u16 = 160;
const H: u16 = 46;

#[test]
fn browser_and_computer_setup_can_install_and_toggle_both_integrations() {
    let mut a = app(true);
    a.open_view("automation");
    let screen = draw(&mut a);
    assert!(screen.contains("JustBrowse") && screen.contains("CUA") && screen.contains("Install CUA"), "{screen}");
    let tabs = a.tabs.len();
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE); // demo: no installer or extra session
    assert_eq!(a.tabs.len(), tabs);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().automation.justbrowse);
    for _ in 0..2 { key(&mut a, KeyCode::Down, KeyModifiers::NONE); } // unavailable connection actions are skipped
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().automation.cua);
    assert!(draw(&mut a).contains("Use CUA in new sessions · off"));
}

#[test]
fn gemini_usage_quick_launch_opens_the_tool_and_model_chooser() {
    let mut a = app(false);
    let compact = a.usage_lines();
    let gemini = compact.iter().find(|line| line.profile.as_deref() == Some("gemini:work")).unwrap();
    assert_eq!(gemini.note.as_deref(), Some("42 req"));
    assert!(gemini.h5.is_none() && gemini.wk.is_none());
    a.launch_usage(bro_core::Harness::Claude, Some("gemini:work".into()));
    let Overlay::Launcher(l) = &a.overlay else { panic!("Gemini must offer a tool choice") };
    assert_eq!(l.spec().unwrap().profile_id.as_deref(), Some("gemini:work"));
    a.usage_expanded = true;
    assert!(a.usage_lines().iter().any(|line| line.profile.as_deref() == Some("gemini:work")));
}

#[test]
fn the_just_superhuman_account_shows_its_credits_under_usage_left_and_launches_on_them() {
    use bro_core::jsh::PROVIDER_ID;
    let mut a = app(false);
    assert!(!a.usage_lines().iter().any(|line| line.profile.as_deref() == Some(PROVIDER_ID)), "signed out: no line");
    a.svc.update(crate::services::demo::fill_jsh);
    for expanded in [false, true] {
        a.usage_expanded = expanded;
        let lines = a.usage_lines();
        let at = lines.iter().position(|line| line.profile.as_deref() == Some(PROVIDER_ID)).expect("a line for the account");
        assert_eq!((lines[at].label.as_str(), lines[at].note.as_deref()), ("Just Superhuman", Some("2,684 credits")));
        assert!(lines[at].h5.is_none() && lines[at].wk.is_none(), "credits, not a meter");
        let gemini = lines.iter().position(|line| line.profile.as_deref().is_some_and(bro_core::profiles::is_gemini_id)).unwrap();
        assert!(at < gemini, "after the logins, ahead of Gemini");
    }
    // a click: the launcher on the account, its models to pick from
    a.launch_usage(bro_core::Harness::Claude, Some(PROVIDER_ID.into()));
    let Overlay::Launcher(l) = &a.overlay else { panic!("the account needs a model picked") };
    let spec = l.spec().unwrap();
    assert_eq!((spec.harness, spec.provider_id.as_deref(), spec.model.as_deref()), (bro_core::Harness::Claude, Some(PROVIDER_ID), Some("claude-opus-5-5")));
}

#[test]
fn the_terminal_usage_view_leads_with_the_just_superhuman_account() {
    let mut a = app(false);
    a.svc.update(crate::services::demo::fill_jsh);
    a.open_view("usage");
    let screen = draw(&mut a);
    if std::env::var_os("BRO_PRINT_SCREEN").is_some() {
        println!("{screen}");
    }
    let at = |s: &str| screen.find(s).unwrap_or_else(|| panic!("{s:?} not on screen:\n{screen}"));
    at("2,684 credits left · $26.84");
    at("790 spent · 3,000 a month · includes 500 one-time");
    at("26 held for replies still being written");
    assert!(at("Just Superhuman   Rivera Studio") < at("claude:local"), "the account comes first");
}

#[test]
fn gemini_subscription_usage_launch_uses_the_connected_subscription() {
    let mut a = app(false);
    let compact = a.usage_lines();
    let google = compact.iter().find(|line| line.profile.as_deref() == Some("gemini-sub:local")).unwrap();
    assert_eq!(google.note.as_deref(), Some("73% left"));
    assert!(google.h5.is_none() && google.wk.is_none());
    a.launch_usage(bro_core::Harness::Codex, Some("gemini-sub:local".into()));
    let Overlay::Launcher(l) = &a.overlay else { panic!("subscription needs a tool and model chooser") };
    let spec = l.spec().unwrap();
    assert_eq!(spec.harness, bro_core::Harness::Codex);
    assert_eq!(spec.profile_id.as_deref(), Some("gemini-sub:local"));
    assert_eq!(spec.model.as_deref(), Some("gemini-4-argon-high"));
}

#[test]
fn gemini_profile_key_input_never_renders_the_secret() {
    let mut a = app(false);
    a.open_view("profiles");
    key(&mut a, KeyCode::Char('g'), KeyModifiers::NONE);
    let id = a.focused().unwrap();
    a.panes.get_mut(&id).unwrap().paste("secret-gemini-credential", &mut crate::pane::Cx {
        id, svc: &a.svc, theme: &a.theme, tx: &a.tx, focused: true, actions: &mut vec![],
    });
    let screen = draw(&mut a);
    assert!(!screen.contains("secret-gemini-credential"));
    assert!(screen.contains("Gemini API key"));
}

#[test]
fn theme_preview_is_revision_bound_cancelable_and_never_saves_preferences() {
    use crate::theme::editor::{Editor,Reply};
    let mut a=app(false);
    let original=a.theme.clone();let setting=a.svc.settings().theme;
    let mut editor=Editor::new(&original,a.tx.clone());editor.revision=2;editor.pending=true;
    let owner=editor.owner;a.theme_editor=Some(editor);
    let palette=||crate::theme::import::parse(include_str!("../../assets/themes/aurora-studio.json"),"aurora",None).unwrap();
    a.theme_editor_reply(Reply::Draft{owner,revision:1,result:Ok(palette())});
    assert_eq!(a.theme.name,original.name,"stale preview ignored");
    a.theme_editor_reply(Reply::Draft{owner,revision:2,result:Ok(palette())});
    assert_eq!(a.theme.name,"__theme_preview");assert_eq!(a.svc.settings().theme,setting);
    a.cancel_theme_editor();assert_eq!(a.theme.name,original.name);
    a.theme_editor_reply(Reply::Draft{owner,revision:2,result:Ok(palette())});
    assert_eq!(a.theme.name,original.name,"closed editor cannot be resurrected");
}

fn app(demo: bool) -> App {
    testkit::isolate();
    let (tx, rx) = std::sync::mpsc::channel();
    std::mem::forget(rx); // keep the channel open; tests don't pump it
    let svc = Services::offline(fallback_settings(), tx.clone());
    App::new(svc, tx, Opts { demo, fixed_demo: true, load_recents: false })
}

#[test]
fn quiet_terminal_polls_do_not_invalidate_a_gui_frame() {
    let mut app = app(true);
    assert!(!app.panes.is_empty());
    app.poll_panes(true);
    app.last_tick.clear();
    assert!(!app.poll_panes(true));
}

/// Run with cargo test --locked --release -p bro-tui --bin bro many_session_redraw -- --ignored --nocapture
#[test]
#[ignore = "release timing for a workspace with one visible terminal"]
fn many_session_redraw() {
    use crate::panes::term::{Meta, Term};
    use crate::services::demo;
    use bro_core::Harness;

    for (count, codex, cols, rows) in [(4, 4, 120, 32), (74, 47, 412, 39)] {
        let mut a = app(false);
        let mut ids = Vec::new();
        for i in 0..count {
            let harness = if i < codex { Harness::Codex } else { Harness::Claude };
            let cwd = demo::root().join(format!("project-{}", i % 14));
            let meta = Meta {
                sid: format!("session-{i}"), harness: Some(harness), profile: None, store: None,
                model: None, label: harness.label().into(), name: Some(format!("Task {i}")),
                renamed: false, project: a.svc.project_for(&cwd), cwd, started: Instant::now(),
                route_id: None, cleanup: vec![], orchestrator: false,
            };
            let mut term = Term::fixed(meta, "", a.svc.clone());
            term.resize(rows, cols);
            term.feed(demo::scene(Some(harness), false, cols, rows).as_bytes());
            term.set_demo_transcript("");
            ids.push(a.new_tab(Box::new(term)));
        }
        a.cur = 0;
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols + 42, rows + 3)).unwrap();
        for changed in [0, 4, count].into_iter().take(if count == 4 { 2 } else { 3 }) {
            let mut samples = vec![];
            for frame in 0..34 {
                for id in &ids[..changed] {
                    a.panes[id].as_term_ref().unwrap().feed(if frame % 2 == 0 { b"\x1b[H-" } else { b"\x1b[H+" });
                }
                let start = Instant::now();
                a.after_events();
                terminal.draw(|f| a.draw(f)).unwrap();
                if frame >= 3 {
                    samples.push(start.elapsed());
                }
            }
            samples.sort_unstable();
            println!("{count} sessions, {changed} changed: median {:?}, p95 {:?}", samples[15], samples[29]);
        }
    }
}

#[test]
fn sidebar_caches_rows_until_their_inputs_change() {
    let mut a = app(true);
    let original = a.sidebar_model();
    assert!(std::sync::Arc::ptr_eq(&original, &a.sidebar_model()));
    a.side.filter = "no matching project".into();
    let filtered = a.sidebar_model();
    assert!(filtered.rows.is_empty());
    assert!(!std::sync::Arc::ptr_eq(&original, &filtered));
    a.svc.update(|state| state.past_revision += 1);
    let refreshed = a.sidebar_model();
    assert!(!std::sync::Arc::ptr_eq(&filtered, &refreshed));
    a.archive.add(["session".into()]);
    assert!(!std::sync::Arc::ptr_eq(&refreshed, &a.sidebar_model()));
}

fn shot(app: &mut App, name: &str) -> String {
    testkit::snapshot(name, W, H, |f| app.draw(f))
}

/// Draw without saving a snapshot (intermediate states).
fn draw(app: &mut App) -> String {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, H)).expect("backend");
    term.draw(|f| app.draw(f)).expect("draw");
    testkit::dump(term.backend().buffer())
}

fn key(app: &mut App, code: KeyCode, m: KeyModifiers) {
    app.key(KeyEvent::new(code, m));
}

#[test]
fn new_session_picker_requests_usage_on_every_launch_path() {
    let mut a = app(false);
    let (tx, rx) = std::sync::mpsc::channel();
    a.svc.set_usage_kick(tx);
    a.open_launcher(None, Place::Tab);
    assert!(rx.try_recv().is_ok());
    a.quick_launch(Some(bro_core::Harness::Codex));
    assert!(rx.try_recv().is_ok());
    a.launch_usage(bro_core::Harness::Codex, Some("codex:team".into()));
    assert!(rx.try_recv().is_ok());
    a.open_view("usage");
    assert!(rx.try_recv().is_ok());
    a.quick_launch(None);
    assert!(rx.try_recv().is_err(), "a plain shell has no account usage to refresh");
}

#[test]
fn quick_agent_runs_your_last_login_in_your_home_folder() {
    let mut a = app(false);
    let recent = |harness, profile: &str, orchestrator| crate::recents::Recent { harness, profile_id: Some(profile.into()), provider_id: None, model: None, cwd: std::env::temp_dir(), permission: bro_core::launch::Permission::Auto, browser: bro_core::browser::BrowserMode::Off, at: 1, orchestrator };
    a.recents.insert(0, recent(bro_core::Harness::Codex, "codex:team", false));
    a.recents.insert(0, recent(bro_core::Harness::Claude, "work", true));
    let l = a.quick_agent_launcher();
    assert_eq!(l.harness, bro_core::Harness::Codex, "the orchestrator's launch isn't your last agent");
    let spec = l.quick_spec().expect("nothing left to pick");
    assert_eq!(spec.cwd, bro_core::util::home_dir());
    assert_eq!(spec.profile_id.as_deref(), Some("codex:team"));
    assert!(!spec.orchestrator);
    assert_eq!(a.keymap.primary(Act::QuickAgent), "alt+q");
}

#[test]
fn new_session_picker_updates_usage_without_losing_choices() {
    let mut a = app(false);
    a.open_launcher(Some(std::env::temp_dir()), Place::SplitRight);
    if let Overlay::Launcher(l) = &mut a.overlay {
        l.harness = bro_core::Harness::Codex;
        l.list_filter = "team".into();
        l.browser = bro_core::browser::BrowserMode::Chrome;
    }
    let dir = match &a.overlay { Overlay::Launcher(l) => l.dir.clone(), _ => unreachable!() };
    a.svc.update(|st| {
        let e = st.usage.get_mut("codex:team").unwrap();
        e.fetching = true;
    });
    a.handle(Event::Services);
    assert!(draw(&mut a).contains("refreshing…"));
    a.svc.update(|st| {
        let e = st.usage.get_mut("codex:team").unwrap();
        e.usage.as_mut().unwrap().five_hour.as_mut().unwrap().used_pct = 28.0;
        e.fetching = false;
        e.error = None;
    });
    a.handle(Event::Services);
    let Overlay::Launcher(l) = &a.overlay else { panic!("launcher closed") };
    assert_eq!(l.spec().unwrap().profile_id.as_deref(), Some("codex:team"));
    assert_eq!(l.list_filter, "team");
    assert_eq!(l.dir, dir);
    assert_eq!(l.place, Place::SplitRight);
    assert_eq!(l.browser, bro_core::browser::BrowserMode::Chrome);
    assert!(draw(&mut a).contains("72% left"));
    a.svc.update(|st| st.usage.get_mut("codex:team").unwrap().error = Some("timeout".into()));
    a.handle(Event::Services);
    let screen = draw(&mut a);
    assert!(screen.contains("stale") && screen.contains("72% left"), "{screen}");
}

#[test]
fn new_session_picker_receives_accounts_loaded_after_it_opens() {
    let mut a = app(false);
    let profiles = a.svc.state().profiles.clone();
    a.svc.update(|st| st.profiles = crate::services::Avail::Loading);
    a.open_launcher(None, Place::Tab);
    a.svc.update(|st| st.profiles = profiles);
    a.handle(Event::Services);
    assert!(draw(&mut a).contains("personal"));
}

#[test]
fn new_session_picker_shows_weekly_only_codex_usage() {
    let mut a = app(false);
    a.svc.update(|st| {
        let e = st.usage.get_mut("codex:local").unwrap();
        let u = e.usage.as_mut().unwrap();
        u.five_hour = None;
        u.weekly.as_mut().unwrap().used_pct = 60.0;
    });
    a.open_launcher(None, Place::Tab);
    if let Overlay::Launcher(l) = &mut a.overlay {
        l.harness = bro_core::Harness::Codex;
        l.list_filter = "local".into();
    }
    let screen = draw(&mut a);
    assert!(screen.lines().any(|row| row.contains("local") && row.contains("weekly") && row.contains("40% left")), "{screen}");
}

#[test]
fn codex_alt_up_reaches_terminal_and_prefix_k_still_navigates() {
    use std::io::Write;
    struct Capture(std::sync::Arc<parking_lot::Mutex<Vec<u8>>>);
    impl Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let mut a = app(true);
    draw(&mut a);
    let upper = a.focused().unwrap();
    let lower = a.open_shell(Some(std::env::temp_dir()), Place::SplitDown);
    // Draw the split so pane navigation knows where above is.
    draw(&mut a);
    let bytes = std::sync::Arc::new(parking_lot::Mutex::new(vec![]));
    let t = a.panes.get_mut(&lower).unwrap().as_term().unwrap();
    t.meta.harness = Some(bro_core::Harness::Codex);
    t.set_test_writer(Box::new(Capture(bytes.clone())));
    a.side_focus = false;
    key(&mut a, KeyCode::Up, KeyModifiers::ALT);
    assert_eq!(&*bytes.lock(), b"\x1b[1;3A");
    assert_eq!(a.focused(), Some(lower), "Codex's key must not move pane focus");
    key(&mut a, KeyCode::Char(' '), KeyModifiers::CONTROL);
    key(&mut a, KeyCode::Char('k'), KeyModifiers::NONE);
    assert_eq!(a.focused(), Some(upper));
    assert_eq!(&*bytes.lock(), b"\x1b[1;3A", "prefix navigation must not reach Codex");
    a.focus_pane(lower);
    a.side_focus = true;
    key(&mut a, KeyCode::Up, KeyModifiers::ALT);
    assert_eq!(&*bytes.lock(), b"\x1b[1;3A", "sidebar focus must not type into Codex");
}

#[test]
fn sidebar_drag_saves_on_release_clamps_and_restores_after_window_resize() {
    let mut a = app(true);
    draw(&mut a);
    let mouse = |a: &mut App, kind, x, y| a.mouse(MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE });
    let edge = a.body.x - 1;
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), edge, 15);
    mouse(&mut a, MouseEventKind::Drag(MouseButton::Left), 57, 15);
    draw(&mut a);
    assert_eq!(a.body.x, 58);
    assert_eq!(a.svc.settings().sidebar_width, None, "don't write settings on every drag event");
    mouse(&mut a, MouseEventKind::Up(MouseButton::Left), 57, 15);
    assert_eq!(a.svc.settings().sidebar_width, Some(58));
    assert!(!a.side_drag && a.sel.is_none() && a.drag.is_none());
    let mut small = ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, H)).unwrap();
    small.draw(|f| a.draw(f)).unwrap();
    assert_eq!(a.body.x, 45, "reserve at least half the window for sessions");
    draw(&mut a);
    assert_eq!(a.body.x, 58, "shrinking a window doesn't overwrite the preferred width");
    let (tx, _) = std::sync::mpsc::channel();
    let mut reopened = App::new(Services::offline(a.svc.settings(), tx.clone()), tx, Opts::default());
    draw(&mut reopened);
    assert_eq!(reopened.body.x, 58);
    a.side_edge_click = None;
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 57, 15);
    mouse(&mut a, MouseEventKind::Drag(MouseButton::Left), 0, 15);
    draw(&mut a);
    assert_eq!(a.body.x, 26);
    mouse(&mut a, MouseEventKind::Drag(MouseButton::Left), 159, 15);
    draw(&mut a);
    assert_eq!(a.body.x, 80);
    mouse(&mut a, MouseEventKind::Up(MouseButton::Left), 159, 15);
    a.side_edge_click = None;
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 79, 15);
    mouse(&mut a, MouseEventKind::Up(MouseButton::Left), 79, 15);
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 79, 15);
    draw(&mut a);
    assert_eq!(a.body.x, 40, "double-click restores adaptive width");
    assert_eq!(a.svc.settings().sidebar_width, None);
    a.overlay = Overlay::Help(crate::help::Help::default());
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 39, 15);
    assert!(!a.side_drag, "overlays own mouse input");
}

#[test]
fn tile_all_shortcut_preserves_splits_focus_and_zoom() {
    let mut a = app(true);
    let focus = a.focused().unwrap();
    let original: Vec<_> = a.tabs.iter().map(|t| format!("{:?}", t.root)).collect();
    // Hidden sidebar rows must not hide sessions from the all-sessions action.
    a.side.filter = "nothing matches".into();
    key(&mut a, KeyCode::Char('t'), KeyModifiers::ALT | KeyModifiers::SHIFT);
    assert!(a.tile_all);
    assert_eq!(a.focused(), Some(focus));
    assert_eq!(a.visible().len(), 5);
    a.side.filter.clear();
    shot(&mut a, "tiled-projects");
    assert_eq!(a.outer.len(), 5);
    let (other, r) = a.outer.iter().find(|(id, _)| !a.tabs[a.cur].root.contains(*id)).copied().unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 5, row: r.y, modifiers: KeyModifiers::NONE });
    assert_eq!(a.focused(), Some(other));
    key(&mut a, KeyCode::Char('z'), KeyModifiers::ALT);
    draw(&mut a);
    assert_eq!(a.outer.len(), 1);
    assert_eq!(a.visible(), vec![other]);
    key(&mut a, KeyCode::Char('z'), KeyModifiers::ALT);
    key(&mut a, KeyCode::Tab, KeyModifiers::CONTROL);
    assert!(a.tile_all && a.stacked(), "cycling sessions keeps the grid");
    a.go_session(focus);
    assert!(a.stacked(), "sidebar picks keep the grid too");
    key(&mut a, KeyCode::Char('T'), KeyModifiers::ALT);
    assert!(!a.stacked() && !a.tile_all);
    assert_eq!(a.focused(), Some(focus));
    assert_eq!(original, a.tabs.iter().map(|t| format!("{:?}", t.root)).collect::<Vec<_>>());
    key(&mut a, KeyCode::Char(' '), KeyModifiers::CONTROL);
    key(&mut a, KeyCode::Char('T'), KeyModifiers::SHIFT);
    assert!(a.tile_all, "prefix T is an alternative when a host captures Alt");
}

#[test]
fn tiled_minimize_button_and_sidebar_visibility_keep_only_the_latest_minimized() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    let before: Vec<_> = a.tabs.iter().map(|t| format!("{:?}", t.root)).collect();
    assert!(draw(&mut a).contains("minimized 0"), "every session tiled: no tabs, the sidebar keeps the switch");
    assert_eq!(a.pane_minimize.len(), 5);
    let first = a.pane_minimize[0];
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: first.0.x + 1, row: first.0.y, modifiers: KeyModifiers::NONE });
    assert_eq!(a.minimized, vec![first.1]);
    assert!(!a.stack.contains(&first.1));
    assert_eq!(a.stack.len(), 4);
    let screen = draw(&mut a);
    assert!(screen.contains("minimized 1"));
    assert!(a.outer.iter().all(|(id, _)| *id != first.1));

    let minimized = a.side_hits.iter().find_map(|(r, hit)| matches!(hit, SideHit::Minimized).then_some(*r)).unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: minimized.x + 1, row: minimized.y, modifiers: KeyModifiers::NONE });
    assert!(a.show_minimized);
    assert_eq!(a.stack.len(), 5);
    draw(&mut a);
    assert!(a.outer.iter().any(|(id, _)| *id == first.1));

    let second = a.pane_minimize.iter().find(|(_, id)| *id != first.1).copied().unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: second.0.x + 1, row: second.0.y, modifiers: KeyModifiers::NONE });
    assert_eq!(a.minimized, vec![second.1], "visible mode releases earlier minimized sessions");
    assert!(!a.show_minimized, "a new minimization returns to hidden mode");
    assert_eq!(a.stack.len(), 4);
    assert!(a.stack.contains(&first.1));
    assert!(!a.stack.contains(&second.1));
    a.toggle_minimized_visibility();
    assert!(a.show_minimized);
    assert_eq!(a.stack.len(), 5);
    a.toggle_minimized_visibility();
    assert!(!a.show_minimized);
    assert_eq!(a.stack.len(), 4);
    assert!(a.stack.contains(&first.1));
    assert!(!a.stack.contains(&second.1));
    a.go_session(second.1);
    assert!(a.minimized.is_empty(), "selecting a hidden session restores it");
    assert_eq!(a.stack.len(), 5);
    a.run_act(Act::TileAll);
    assert!(!a.tile_all);
    assert_eq!(before, a.tabs.iter().map(|t| format!("{:?}", t.root)).collect::<Vec<_>>());
}

#[test]
fn all_tiled_sessions_can_be_minimized_and_shown_again() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    let ids = a.stack.clone();
    for id in &ids {
        a.minimize_pane(*id);
    }
    assert!(a.tile_all && a.stack.is_empty());
    assert_eq!(a.minimized.len(), ids.len());
    assert!(a.visible().is_empty());
    assert!(draw(&mut a).contains("All sessions minimized"));
    a.toggle_minimized_visibility();
    assert_eq!(a.visible().len(), ids.len());
    assert_eq!(a.minimized.len(), ids.len());
    a.toggle_minimized_visibility();
    a.go_session(ids[0]);
    assert_eq!(a.visible(), vec![ids[0]]);
    assert_eq!(a.minimized.len(), ids.len() - 1);
}

#[test]
fn a_new_session_joins_the_grid_when_the_others_are_minimized() {
    use crate::panes::term::Term;
    let mut a = app(true);
    a.run_act(Act::TileAll);
    let ids = a.stack.clone();
    let meta = a.panes[&ids[0]].as_term_ref().unwrap().meta.clone();
    for id in &ids {
        a.minimize_pane(*id);
    }
    let added = a.new_tab(Box::new(Term::fixed(meta, "new session", a.svc.clone())));
    assert!(a.tile_all);
    assert_eq!(a.visible(), vec![added]);
    assert_eq!(a.minimized.len(), ids.len());
    a.close(added);
    assert!(a.tile_all && a.visible().is_empty());
    a.toggle_minimized_visibility();
    assert_eq!(a.visible().len(), ids.len());
    a.close(ids[0]);
    assert!(!a.minimized.contains(&ids[0]));
    assert_eq!(a.visible().len(), ids.len() - 1);
}

#[test]
fn tiled_sessions_follow_new_sessions_and_closes_without_losing_focus() {
    use crate::panes::term::Term;
    let mut a = app(true);
    let origin = a.focused().unwrap();
    let meta = a.panes[&origin].as_term_ref().unwrap().meta.clone();
    a.run_act(Act::TileAll);
    let added = a.new_tab(Box::new(Term::fixed(meta, "new session", a.svc.clone())));
    assert_eq!(a.stack.len(), 6);
    assert_eq!(a.focused(), Some(added));
    key(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!(a.stack.len(), 5);
    assert!(a.focused().is_some_and(|id| a.panes.contains_key(&id)));
    let survivor = *a.stack.last().unwrap();
    for id in a.stack.clone().into_iter().filter(|id| *id != survivor) {
        a.close(id);
    }
    assert!(!a.stacked());
    assert_eq!(a.focused(), Some(survivor));
    a.close(survivor);
    assert!(a.tabs.is_empty());
    a.run_act(Act::TileAll);
    assert!(!a.tile_all && a.stack.is_empty());
    draw(&mut a);
}

#[test]
fn project_row_tiles_only_its_sessions_then_all() {
    let mut a = app(true);
    let live = a.live_infos();
    let all = live.len();
    // a project with two or more sessions
    let key = live.iter().map(|l| l.project_key.clone()).find(|k| live.iter().filter(|l| l.project_key == *k).count() >= 2).expect("demo has a project with two sessions");
    let mine = live.iter().filter(|l| l.project_key == key).count();
    assert!(mine < all);
    let row = a.rows().iter().position(|r| matches!(r, crate::sidebar::Row::Project { key: k, .. } if *k == key)).unwrap();
    a.activate_row(row);
    assert_eq!(a.tile_project.as_deref(), Some(key.as_str()));
    assert_eq!(a.visible().len(), mine);
    assert!(a.visible().iter().all(|id| live.iter().any(|l| l.pane == *id && l.project_key == key)));
    let s = shot(&mut a, "tiled-one-project");
    assert!(s.contains("▦"), "{s}");
    a.activate_row(row);
    assert!(a.tile_all && a.tile_project.is_none());
    assert_eq!(a.visible().len(), all);
    // and from there the same project again narrows the grid
    a.activate_row(row);
    assert_eq!(a.visible().len(), mine);
    // the tile-all shortcut widens a project grid rather than leaving it
    a.run_act(Act::TileAll);
    assert!(a.tile_all && a.tile_project.is_none());
    assert_eq!(a.visible().len(), all);
}

#[test]
fn session_tabs_list_the_project_youre_in_under_its_name_and_every_session_has_none() {
    use super::project_tabs::{SessionTab, StripHit, StripTab};
    use ratatui::{backend::TestBackend, Terminal};
    let mut a = app(true);
    let mut term = Terminal::new(TestBackend::new(W, H)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    // the session you're on lists its project's sessions, under the project's name
    let first = a.focused().unwrap();
    let live = a.live_infos();
    let key = live.iter().find(|l| l.pane == first).unwrap().project_key.clone();
    assert_eq!(a.scope, StripTab::Project(key.clone()));
    assert_eq!(a.strip.height, 1, "the strip takes the top row over the sessions");
    assert_eq!(a.body.y, a.strip.y + 1);
    let head = a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::Scope(StripTab::Project(k)) if *k == key).then_some(*r)).expect("the project's name heads the strip");
    let grid = strip_hit(&a, &StripHit::Grid).expect("then All");
    assert!(head.x >= a.side_area.right() && head.right() < grid.x, "the project, then All, beside the sidebar");
    assert_eq!(term.backend().buffer()[(head.x + 1, head.y)].fg, a.project_color(&key), "its name in its colour");
    let mine: Vec<PaneId> = live.iter().filter(|l| l.project_key == key).map(|l| l.pane).collect();
    for id in &mine {
        let r = strip_hit(&a, &StripHit::Session(*id)).unwrap_or_else(|| panic!("a tab for session {id}"));
        if a.showing_session() != Some(SessionTab::Session(*id)) {
            assert_eq!(term.backend().buffer()[(r.x + 1, r.y)].fg, a.project_color(&key), "led in its project's color");
        }
    }
    assert!(live.iter().filter(|l| l.project_key != key).all(|l| strip_hit(&a, &StripHit::Session(l.pane)).is_none()), "no other project's sessions");
    let strip = strip_line(&mut a);
    assert!(strip.contains(&format!("▦ All {}", mine.len())), "{strip}");

    // a session's tab shows it on its own
    let other = a.session_tabs().into_iter().find(|t| t.done).unwrap().id; // (in a layout of its own)
    let r = strip_hit(&a, &StripHit::Session(other)).unwrap();
    click_at(&mut a, r, MouseButton::Left);
    assert_eq!(a.visible(), vec![other]);
    assert_eq!(a.showing_session(), Some(SessionTab::Session(other)));
    a.after_events();
    assert_eq!(a.scope, StripTab::Project(key.clone()));
    term.draw(|f| a.draw(f)).unwrap();
    let r = strip_hit(&a, &StripHit::Session(other)).unwrap();
    assert_eq!(term.backend().buffer()[(r.x + 1, r.y)].bg, a.project_color(&key), "the showing tab is solid in its color");
    shot(&mut a, "session-tabs");
    // All tiles the project's sessions, and again goes back to the session you're on
    let r = strip_hit(&a, &StripHit::Grid).unwrap();
    click_at(&mut a, r, MouseButton::Left);
    assert!(a.tile_all && a.tile_project.as_deref() == Some(key.as_str()));
    assert_eq!(a.visible().len(), mine.len());
    assert_eq!(a.showing_session(), Some(SessionTab::Grid));
    draw(&mut a);
    let r = strip_hit(&a, &StripHit::Grid).unwrap();
    click_at(&mut a, r, MouseButton::Left);
    assert!(!a.stacked());
    assert_eq!(a.focused(), Some(other), "All again: back to the one session, like the shortcut");

    // every session tiled has no strip; one of them on its own lists its project's again
    a.show_tab(StripTab::All);
    draw(&mut a);
    assert_eq!(a.scope, StripTab::All);
    assert_eq!(a.strip.height, 0, "no tabs over every session");
    assert!(!a.side_hits.iter().any(|(_, h)| matches!(h, SideHit::Strip(_))));
    let gains = session_in(&a, "justgains");
    a.go_session(gains);
    draw(&mut a);
    assert_eq!(a.scope, StripTab::All, "moving about the grid keeps it");
    a.run_act(Act::TileAll);
    draw(&mut a);
    assert_eq!(a.scope, StripTab::Project(tab_key(&a, "justgains")));
    assert_eq!(a.strip.height, 1);
}

#[test]
fn project_chrome_matches_sidebar_and_focus_is_distinct_in_dark_and_light_themes() {
    use ratatui::{backend::TestBackend, style::Color, Terminal};
    for name in ["graphite", "paper"] {
        let mut a = app(true);
        a.theme = crate::theme::get(name);
        a.run_act(Act::TileAll);
        let mut term = Terminal::new(TestBackend::new(W, H)).unwrap();
        term.draw(|f| a.draw(f)).unwrap();
        let focus = a.focused().unwrap();
        for &(id, area) in &a.outer {
            let project = &a.panes[&id].as_term_ref().unwrap().meta.project;
            let color = a.project_color(&project.key);
            let buf = term.backend().buffer();
            let corner = &buf[(area.x, area.y)];
            assert_eq!(buf[(area.x + 2, area.y)].symbol(), "−");
            let head = &buf[(area.x + 4, area.y)];
            if id == focus {
                assert_eq!(corner.symbol(), "┏");
                assert_eq!(corner.fg, color);
                assert_eq!(head.bg, color);
                assert_eq!(head.symbol(), "▶");
            } else {
                assert_eq!(corner.symbol(), "╭");
                assert_ne!(head.bg, color);
            }
            let row_idx = a.rows().iter().position(|r| matches!(r, crate::sidebar::Row::Live { info, .. } if info.pane == id)).unwrap();
            let row = a.side_hits.iter().find(|(_, h)| matches!(h, SideHit::Row(i) if *i == row_idx)).unwrap().0;
            assert_eq!(buf[(row.x, row.y)].fg, color);
            let inner = a.inner.iter().find(|(i, _)| *i == id).unwrap().1;
            assert_ne!(buf[(inner.x, inner.y)].bg, color, "project chrome doesn't recolor terminal output");
        }
        assert_ne!(a.project_color("a"), Color::Reset);
        // the folder name alone decides: same name, same color, wherever it lives and whatever else is open
        assert_eq!(a.project_color("f:/work/justgains"), a.project_color("c:/users/james/JustGains"));
        assert_eq!(a.project_color("f:/work/justgains"), crate::theme::project_color("d:/elsewhere/JUSTGAINS", &crate::theme::get(name)));
        assert_ne!(a.project_color("f:/work/justgains"), a.project_color("f:/work/bro-cli-v2"));
        shot(&mut a, &format!("tiled-{name}"));
    }
}

#[test]
fn system_desktop_needs_explicit_confirmation() {
    let mut a = app(true);
    a.overlay = Overlay::Confirm(super::overlays::Confirm {
        text: "Install?".into(), detail: "Test".into(),
        action: super::overlays::ConfirmAction::SystemDesktop(0),
    });
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::Confirm(_)));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::None));
}

#[test]
fn confirm_dialogs_answer_to_clicks_on_yes_and_no() {
    let mut a = app(true);
    let id = a.focused().unwrap();
    a.panes.get_mut(&id).unwrap().as_term().unwrap().demo_activity = Some(Activity::Working);
    let click = |a: &mut App, r: Rect| a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
    a.ask_close(id);
    assert!(matches!(a.overlay, super::overlays::Overlay::Confirm(_)), "a busy session asks first");
    draw(&mut a);
    let no = a.confirm_hits.iter().find(|(_, yes)| !yes).unwrap().0;
    click(&mut a, no);
    assert!(!a.overlay.is_open() && a.panes.contains_key(&id), "No keeps the session");
    a.ask_close(id);
    draw(&mut a);
    // A click elsewhere inside the dialog does nothing; the dialog stays.
    let yes = a.confirm_hits.iter().find(|(_, yes)| *yes).unwrap().0;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: yes.x, row: yes.y - 2, modifiers: KeyModifiers::NONE });
    assert!(a.overlay.is_open());
    click(&mut a, yes);
    assert!(!a.overlay.is_open() && !a.panes.contains_key(&id), "Yes closes it");
}

#[test]
fn clicking_an_agents_prompt_option_answers_it() {
    use crate::panes::term::Term;
    let mut a = app(true);
    let meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
    let screen = "● Bash(rm -rf target)\r\n\r\n Do you want to proceed?\r\n ❯ 1. Yes\r\n   2. Yes, and don't ask again for rm commands\r\n   3. No, and tell Claude what to do differently (esc)\r\n";
    let id = a.new_tab(Box::new(Term::fixed(meta, screen, a.svc.clone())));
    draw(&mut a);
    let inner = a.inner.iter().find(|(i, _)| *i == id).unwrap().1;
    let row_of = |text: &str| screen.split("\r\n").position(|l| l.contains(text)).unwrap() as u16;
    let click = |a: &mut App, row: u16| a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: inner.x + 6, row: inner.y + row, modifiers: KeyModifiers::NONE });
    let sent = |a: &mut App| std::mem::take(&mut a.panes.get_mut(&id).unwrap().as_term().unwrap().sent);
    // Not waiting on anything: numbered lines are just text.
    click(&mut a, row_of("2. Yes"));
    assert!(sent(&mut a).is_empty());
    a.panes.get_mut(&id).unwrap().as_term().unwrap().demo_activity = Some(Activity::Blocked);
    click(&mut a, row_of("2. Yes"));
    assert_eq!(sent(&mut a), b"\x1b[B\r", "move the option cursor, then commit once");
    click(&mut a, row_of("3. No"));
    assert!(sent(&mut a).is_empty(), "another click on the same prompt cannot submit a second answer");
    click(&mut a, row_of("Do you want"));
    assert!(sent(&mut a).is_empty(), "the question itself isn't an option");
    // Hovering an option highlights its row.
    a.hover = ratatui::layout::Position { x: inner.x + 6, y: inner.y + row_of("1. Yes") };
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, H)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let buf = term.backend().buffer();
    let lit = buf[(inner.x + 1, inner.y + row_of("1. Yes"))].bg;
    let plain = buf[(inner.x + 1, inner.y + row_of("2. Yes"))].bg;
    assert_ne!(lit, plain, "the hovered option stands out");
}

#[test]
fn ctrl_clicking_a_session_grows_it_and_snaps_back() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    draw(&mut a);
    let base = a.outer.clone();
    assert!(base.len() >= 3);
    let ids = |v: &[(PaneId, Rect)]| v.iter().map(|x| x.0).collect::<Vec<_>>();
    let at = |a: &App, id: PaneId| a.outer.iter().find(|(p, _)| *p == id).unwrap().1;
    let ctrl = |a: &mut App, r: Rect| a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 8, row: r.y, modifiers: KeyModifiers::CONTROL });
    let (small, r) = *base.iter().min_by_key(|(_, r)| r.width as u32 * r.height as u32).unwrap();
    ctrl(&mut a, r);
    assert_eq!((a.priority, a.focused()), (Some(small), Some(small)), "ctrl+click grows and focuses");
    let screen = draw(&mut a);
    let grown = at(&a, small);
    assert!(grown.width > r.width || grown.height > r.height, "{r:?} -> {grown:?}");
    assert_eq!(ids(&a.outer), ids(&base), "no session moves to another slot");
    assert!(screen.contains("grown ·") && screen.contains("restores"), "hint names the snap-back key");
    // again: back to exactly what it was
    ctrl(&mut a, grown);
    assert_eq!(a.priority, None);
    draw(&mut a);
    assert_eq!(a.outer, base);
    // ctrl+click another session: the priority moves there
    ctrl(&mut a, r);
    draw(&mut a);
    let (other, _) = *base.iter().find(|(p, _)| *p != small).unwrap();
    let r2 = at(&a, other);
    ctrl(&mut a, r2);
    a.after_events();
    assert_eq!(a.priority, Some(other));
    draw(&mut a);
    // a plain click elsewhere focuses that session and the grown one snaps back
    let (third, _) = *base.iter().find(|(p, _)| *p != small && *p != other).unwrap();
    let r3 = at(&a, third);
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r3.x + 8, row: r3.y, modifiers: KeyModifiers::NONE });
    a.after_events();
    assert_eq!((a.priority, a.focused()), (None, Some(third)));
    draw(&mut a);
    assert_eq!(a.outer, base);
}

#[test]
fn ctrl_up_grows_the_focused_session_and_moving_on_snaps_it_back() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    draw(&mut a);
    let base = a.outer.clone();
    let focus = a.focused().unwrap();
    key(&mut a, KeyCode::Up, KeyModifiers::CONTROL);
    a.after_events();
    assert_eq!(a.priority, Some(focus), "ctrl+up grows the focused session");
    draw(&mut a);
    key(&mut a, KeyCode::Up, KeyModifiers::CONTROL);
    a.after_events();
    assert_eq!(a.priority, None, "ctrl+up again snaps back");
    draw(&mut a);
    assert_eq!(a.outer, base);
    key(&mut a, KeyCode::Up, KeyModifiers::CONTROL);
    key(&mut a, KeyCode::Down, KeyModifiers::CONTROL);
    a.after_events();
    assert_eq!(a.priority, None, "ctrl+down snaps back");
    // Grown, then move to another session: the grow resets.
    key(&mut a, KeyCode::Up, KeyModifiers::CONTROL);
    a.after_events();
    assert_eq!(a.priority, Some(focus));
    a.run_act(Act::NextSession);
    a.after_events();
    assert_ne!(a.focused(), Some(focus));
    assert_eq!(a.priority, None, "moving to another session resets the grow");
    draw(&mut a);
    assert_eq!(a.outer, base);
}

#[test]
fn alt_double_click_turns_a_card_over_and_back() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    draw(&mut a);
    let focus = a.focused().unwrap();
    let (other, _) = a.outer.iter().find(|(id, _)| *id != focus).copied().unwrap();
    let inner = a.inner.iter().find(|(id, _)| *id == other).unwrap().1;
    let click = |a: &mut App, mods| {
        a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: inner.x + 3, row: inner.y + 1, modifiers: mods });
        a.mouse(MouseEvent { kind: MouseEventKind::Up(MouseButton::Left), column: inner.x + 3, row: inner.y + 1, modifiers: mods });
    };
    click(&mut a, KeyModifiers::ALT);
    assert!(a.flips.is_empty(), "one alt+click does nothing");
    click(&mut a, KeyModifiers::ALT);
    assert!(a.flips.get(&other).is_some_and(|f| f.back), "alt+double-click turns it over");
    assert_eq!(a.focused(), Some(other));
    assert!(!a.stack_zoom, "and doesn't zoom");
    // landed: the back is drawn in place of the program
    a.flips.get_mut(&other).unwrap().at -= crate::card::TURN;
    let buf = draw_buf(&mut a, W, H);
    let row =|y: u16| (inner.x..inner.right()).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>();
    assert!((inner.y..inner.bottom()).any(|y| row(y).contains("now  ")), "the back shows: {:?}", (inner.y..inner.bottom()).map(row).collect::<Vec<_>>());
    // typing turns it face up
    key(&mut a, KeyCode::Char('x'), KeyModifiers::NONE);
    assert!(a.flips.get(&other).is_some_and(|f| !f.back));
    a.flips.get_mut(&other).unwrap().at -= crate::card::TURN;
    draw(&mut a);
    assert!(a.flips.is_empty(), "face up again, nothing left to track");
}

#[test]
fn holding_alt_shows_key_hints_where_they_apply() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    draw(&mut a);
    let focus = a.focused().unwrap();
    let screen = |a: &mut App| draw(a);
    let before = screen(&mut a);
    // a quick press: nothing yet
    a.handle(crate::pane::Event::Alt(true));
    assert!(!a.alt_hints());
    assert!(a.alt_wake().is_some_and(|d| d <= crate::app::alt_hints::HOLD + std::time::Duration::from_millis(5)), "the loop wakes when they're due");
    // held: every card says what alt+double-click does, the focused one lists its keys, sessions show their jump key
    a.alt_down = Some(std::time::Instant::now() - crate::app::alt_hints::HOLD);
    assert!(a.alt_hints());
    let buf = draw_buf(&mut a, W, H);
    let row = |y: u16, r: ratatui::layout::Rect| (r.x..r.right()).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>();
    for (id, r) in a.outer.clone() {
        let edge = row(r.bottom() - 1, r);
        if r.width >= 30 {
            assert!(edge.contains("dbl-click  flip"), "{edge}");
        }
        if id == focus && r.width >= 50 {
            assert!(edge.contains(" i  flip ") && edge.contains(" I  flip all "), "{edge}");
        }
    }
    let (_, wide) = a.outer.iter().find(|(id, r)| *id != focus && r.width >= 45).copied().unwrap();
    assert!(row(wide.bottom() - 1, wide).contains("  go "), "other cards show their jump key");
    let sidebar: String = (a.side_area.y..a.side_area.bottom()).map(|y| row(y, a.side_area)).collect::<Vec<_>>().join("\n");
    assert!(sidebar.contains("Continue  r "), "continue shows its key beside it:\n{sidebar}");
    let (nx, ny) = (a.side_area.y..a.side_area.bottom())
        .find_map(|y| row(y, a.side_area).find("+ New").map(|i| (a.side_area.x + row(y, a.side_area)[..i].chars().count() as u16 + 2, y)))
        .expect("the new-session button");
    assert_eq!(buf[(nx, ny)].symbol(), "N");
    assert!(buf[(nx, ny)].modifier.contains(ratatui::style::Modifier::REVERSED), "alt+n lights the N of New");
    // a key, or letting go, puts them away
    a.handle(crate::pane::Event::Input(crossterm::event::Event::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))));
    assert!(!a.alt_hints());
    a.alt_down = Some(std::time::Instant::now() - crate::app::alt_hints::HOLD);
    a.handle(crate::pane::Event::Alt(false));
    assert!(!a.alt_hints());
    assert_eq!(screen(&mut a), before);
    // a mouse move with alt held counts as holding it (terminals that don't report a bare alt)
    a.mouse(MouseEvent { kind: MouseEventKind::Moved, column: 50, row: 5, modifiers: KeyModifiers::NONE });
    a.handle(crate::pane::Event::Input(crossterm::event::Event::Mouse(MouseEvent { kind: MouseEventKind::Moved, column: 50, row: 5, modifiers: KeyModifiers::ALT })));
    assert!(a.alt_down.is_some());
    a.handle(crate::pane::Event::Input(crossterm::event::Event::Mouse(MouseEvent { kind: MouseEventKind::Moved, column: 51, row: 5, modifiers: KeyModifiers::NONE })));
    assert!(a.alt_down.is_none());
}

#[test]
fn the_summary_screensaver_turns_everything_over_and_a_touch_turns_it_back() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    draw(&mut a);
    let on_screen: Vec<_> = a.outer.iter().map(|(id, _)| *id).collect();
    let input = |a: &mut App, ev: crossterm::event::Event| a.handle(crate::pane::Event::Input(ev));
    let land = |a: &mut App| {
        for f in a.flips.values_mut() {
            f.at -= crate::card::TURN * 8;
        }
        draw(a);
    };
    // off by default: nothing happens however long you're away
    a.last_input -= std::time::Duration::from_secs(3600);
    a.after_events();
    assert!(a.flips.is_empty() && a.screensaver_wake().is_none());
    // on: one you turned yourself stays turned through it
    let mut s = a.svc.settings();
    s.summary_screensaver_secs = 60;
    a.svc.save_settings(s);
    a.flip_pane(on_screen[0]);
    land(&mut a);
    a.last_input = std::time::Instant::now();
    a.after_events();
    assert_eq!(a.flips.len(), 1, "not yet");
    assert!(a.screensaver_wake().is_some_and(|d| d > std::time::Duration::from_secs(50)), "the loop wakes when it's due");
    a.last_input -= std::time::Duration::from_secs(61);
    a.after_events();
    assert!(on_screen.iter().all(|id| a.flips.get(id).is_some_and(|f| f.back)), "away long enough: all turned over");
    assert_eq!(a.saver.len(), on_screen.len() - 1);
    land(&mut a);
    // the key that wakes it does only that
    let focus = a.focused().unwrap();
    let typed = a.panes.get(&focus).and_then(|p| p.as_term_ref()).map(|t| t.parser_for_test().lock().screen().contents());
    input(&mut a, crossterm::event::Event::Key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE)));
    assert!(a.saver.is_empty());
    assert_eq!(a.panes.get(&focus).and_then(|p| p.as_term_ref()).map(|t| t.parser_for_test().lock().screen().contents()), typed, "the wake key isn't typed");
    land(&mut a);
    assert_eq!(a.flips.keys().copied().collect::<Vec<_>>(), vec![on_screen[0]], "back as they were: yours still over");
    // a mouse move counts as a touch too, and restarts the wait
    a.last_input -= std::time::Duration::from_secs(61);
    a.after_events();
    assert!(!a.saver.is_empty());
    input(&mut a, crossterm::event::Event::Mouse(MouseEvent { kind: MouseEventKind::Moved, column: 60, row: 10, modifiers: KeyModifiers::NONE }));
    assert!(a.saver.is_empty() && a.last_input.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
fn links_and_files_on_a_turned_card_open_on_click() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    draw(&mut a);
    let id = a.focused().unwrap();
    a.flip_pane(id);
    a.flips.get_mut(&id).unwrap().at -= crate::card::TURN;
    draw(&mut a);
    // the demo's shells have no links: give the card one as the draw would have
    let inner = a.inner.iter().find(|(p, _)| *p == id).unwrap().1;
    let row = ratatui::layout::Rect { y: inner.y + 3, height: 1, ..inner };
    a.card_links = vec![(row, id, "http://localhost:5173/".into())];
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: row.x + 4, row: row.y, modifiers: KeyModifiers::NONE });
    assert!(a.flips.get(&id).is_some_and(|f| f.back), "a click on a link opens it and leaves the card over");
}

#[test]
fn keys_turn_the_focused_card_or_all_of_them() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    draw(&mut a);
    let focus = a.focused().unwrap();
    let land = |a: &mut App| {
        for f in a.flips.values_mut() {
            f.at -= crate::card::TURN * 4;
        }
        draw(a);
    };
    // alt+i: the focused one, and again face up
    key(&mut a, KeyCode::Char('i'), KeyModifiers::ALT);
    assert_eq!(a.flips.keys().copied().collect::<Vec<_>>(), vec![focus]);
    land(&mut a);
    key(&mut a, KeyCode::Char('i'), KeyModifiers::ALT);
    land(&mut a);
    assert!(a.flips.is_empty());
    // alt+I: every session on screen, one after another; with one already over, the rest join it
    a.flip_pane(focus);
    key(&mut a, KeyCode::Char('I'), KeyModifiers::ALT);
    let on_screen: Vec<_> = a.outer.iter().map(|(id, _)| *id).collect();
    assert_eq!(on_screen.len(), 5);
    assert!(on_screen.iter().all(|id| a.flips.get(id).is_some_and(|f| f.back)), "all turned over");
    let mut starts: Vec<_> = on_screen.iter().filter(|id| **id != focus).map(|id| a.flips[id].at).collect();
    starts.sort();
    starts.dedup();
    assert_eq!(starts.len(), 4, "a beat apart");
    land(&mut a);
    // again: all face up
    key(&mut a, KeyCode::Char('I'), KeyModifiers::ALT);
    assert!(a.flips.values().all(|f| !f.back));
    land(&mut a);
    assert!(a.flips.is_empty());
}

#[test]
fn double_clicking_a_pane_goes_full_screen_and_back() {
    let mut a = app(true);
    a.run_act(Act::TileAll);
    draw(&mut a);
    assert_eq!(a.outer.len(), 5);
    let focus = a.focused().unwrap();
    let (other, r) = a.outer.iter().find(|(id, _)| *id != focus).copied().unwrap();
    let click = |a: &mut App, x, y| a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE });
    let release = |a: &mut App, x, y| a.mouse(MouseEvent { kind: MouseEventKind::Up(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE });
    // One click only focuses.
    click(&mut a, r.x + 5, r.y);
    release(&mut a, r.x + 5, r.y);
    assert_eq!(a.focused(), Some(other));
    assert!(!a.stack_zoom);
    // A second click on the header: full screen.
    click(&mut a, r.x + 5, r.y);
    release(&mut a, r.x + 5, r.y);
    assert!(a.stack_zoom, "double-click zooms");
    draw(&mut a);
    assert_eq!(a.outer.len(), 1);
    assert_eq!(a.visible(), vec![other]);
    // Double-click inside the full-screen pane's content: back to the tiles.
    let inner = a.inner.iter().find(|(id, _)| *id == other).unwrap().1;
    for _ in 0..2 {
        click(&mut a, inner.x + 4, inner.y + 2);
        release(&mut a, inner.x + 4, inner.y + 2);
    }
    assert!(!a.stack_zoom, "double-click again restores the grid");
    draw(&mut a);
    assert_eq!(a.outer.len(), 5);
    assert!(a.tile_all && a.stacked());
    // Two single clicks too far apart in time are not a double-click.
    let (_, r) = a.outer.iter().find(|(id, _)| *id == other).copied().unwrap();
    click(&mut a, r.x + 5, r.y);
    a.last_pane_click = a.last_pane_click.map(|(at, id, pos)| (at - std::time::Duration::from_millis(600), id, pos));
    click(&mut a, r.x + 5, r.y);
    assert!(!a.stack_zoom);
    // Split tabs zoom the same way.
    key(&mut a, KeyCode::Char('T'), KeyModifiers::ALT);
    assert!(!a.stacked());
    draw(&mut a);
    let (id, r) = a.outer[0];
    click(&mut a, r.x + 3, r.y);
    click(&mut a, r.x + 3, r.y);
    assert!(a.tabs[a.cur].zoom && a.focused() == Some(id));
    click(&mut a, r.x + 3, r.y);
    click(&mut a, r.x + 3, r.y);
    assert!(!a.tabs[a.cur].zoom);
}

/// A project's sessions as in a busy day: one on another login, five on the same one, two of them titled.
fn same_login_workspace() -> App {
    use crate::panes::term::{Meta, Term};
    let mut a = app(false);
    let cwd = crate::services::demo::root().join("bro-cli-v2");
    let sessions = [("CPF", None), ("local", Some("Fix the proxy retry")), ("local", None), ("local", Some("Group the tiles")), ("local", None), ("local", None)];
    for (i, (login, title)) in sessions.into_iter().enumerate() {
        let meta = Meta {
            sid: format!("same-{i}"),
            harness: Some(bro_core::Harness::Claude),
            profile: Some(format!("claude:{login}")),
            store: None,
            model: None,
            label: format!("claude · {login}"),
            name: None,
            renamed: false,
            project: a.svc.project_for(&cwd),
            cwd: cwd.clone(),
            started: Instant::now(),
            route_id: None,
            cleanup: vec![],
            orchestrator: false,
        };
        let osc = title.map(|t| format!("\x1b]0;\u{2733} {t}\x07")).unwrap_or_default();
        let screen = format!("{osc}{}", crate::services::demo::transcript(Some(bro_core::Harness::Claude)));
        a.new_tab(Box::new(Term::fixed(meta, &screen, a.svc.clone())));
    }
    a.run_act(Act::TileAll);
    a
}

#[test]
fn tiles_of_one_project_and_agent_share_one_frame_whatever_their_login() {
    let mut a = same_login_workspace();
    let s = testkit::snapshot("tiles_same_login", 200, 50, |f| a.draw(f));
    if std::env::var("BRO_PRINT_TILES").is_ok() {
        eprintln!("{s}");
    }
    let claude = ui::harness_glyph(Some(bro_core::Harness::Claude));
    let groups: Vec<(String, usize)> = a.tile_groups().into_iter().map(|(_, label, ids)| (label, ids.len())).collect();
    assert_eq!(groups, vec![(format!("bro-cli-v2 · {claude} claude"), 6)]);
    assert_eq!(s.matches("bro-cli-v2 ·").count(), 1, "only the frame names the project: {s}");
    assert!(s.contains(&format!("● bro-cli-v2 · {claude} claude · 6 sessions")), "{s}");
    assert!(s.contains(" 2 · Fix the proxy retry · local "), "a framed tile goes by its number, title and login: {s}");
    assert!(s.contains(" 1 · CPF "), "{s}");
    assert!(!s.contains("— "), "the project's own folder isn't repeated: {s}");
}

#[test]
fn shared_borders_draw_one_line_between_tiles_and_keep_it_draggable() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut a = same_login_workspace();
    let mut s = a.svc.settings();
    s.shared_borders = true;
    a.svc.save_settings(s);
    let (w, h) = (200, 50);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let buf = term.backend().buffer().clone();
    let dump = testkit::snapshot("tiles_shared_borders", w, h, |f| a.draw(f));
    if std::env::var("BRO_PRINT_TILES").is_ok() {
        eprintln!("{dump}");
    }
    let sym = |x: u16, y: u16| buf[(x, y)].symbol().to_string();
    // two tiles side by side, as laid out
    let (left, right) = a.outer.iter().flat_map(|&(_, l)| a.outer.iter().map(move |&(_, r)| (l, r))).find(|(l, r)| r.x == l.right() && r.y == l.y).expect("tiles side by side");
    let y = left.y + 4;
    assert_eq!(sym(right.x, y), "│", "one line between them");
    assert_ne!(sym(left.right() - 1, y), "│", "the left tile's own edge is gone: {dump}");
    for row in left.y + 1..left.bottom() - 1 {
        assert_eq!((sym(right.x - 1, row), sym(right.x + 1, row)), (" ".to_string(), " ".to_string()), "a blank column each side of the line, row {row}: {dump}");
    }
    // two tiles one above the other: the lower one's title band is the only line between them
    let (upper, lower) = a.outer.iter().flat_map(|&(_, u)| a.outer.iter().map(move |&(_, l)| (u, l))).find(|(u, l)| l.y == u.bottom() && l.x == u.x).expect("tiles stacked");
    let band: String = (lower.x + 1..lower.right() - 1).map(|x| sym(x, lower.y)).collect();
    assert!(band.contains("○ idle"), "status moves up beside the title: {band:?}");
    let above: String = (upper.x + 1..upper.right() - 1).map(|x| sym(x, upper.bottom() - 1)).collect();
    assert!(!above.contains('─'), "no second line above the band: {above:?}");
    let upper_inner = a.inner.iter().find(|(_, i)| upper.contains(i.as_position())).unwrap().1;
    assert_eq!(upper_inner.bottom() + 1, lower.y, "a blank row between the upper tile's text and the band below");
    let outer_left = a.outer.iter().map(|(_, r)| r.x).min().unwrap();
    let edge_inner = a.inner.iter().map(|(_, i)| i.x).min().unwrap();
    assert_eq!(edge_inner, outer_left + 1, "no padding on a side that faces the edge");
    assert!(dump.contains('┼') || dump.contains('┬') || dump.contains('├'), "corners join: {dump}");
    // the shared line still drags; the column it replaced is the left tile's content
    let mid = left.y + left.height / 2;
    assert!(a.tile_edge(Position { x: right.x, y: mid }).is_some_and(|e| e.1 == 0));
    assert!(a.tile_edge(Position { x: left.right() - 1, y: mid }).is_none());

    // off again: every tile its own outline
    let mut s = a.svc.settings();
    s.shared_borders = false;
    a.svc.save_settings(s);
    term.draw(|f| a.draw(f)).unwrap();
    let buf = term.backend().buffer().clone();
    assert_eq!(buf[(left.right() - 1, y)].symbol(), "│");
}

#[test]
fn tile_groups_of_two_or_more_get_one_ruled_frame_and_lone_tiles_keep_their_header() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut a = same_login_workspace();
    let mut term = Terminal::new(TestBackend::new(W, H)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let buf = term.backend().buffer().clone();
    if std::env::var("BRO_PRINT_TILES").is_ok() {
        for y in 0..H {
            let row: String = (0..W).map(|x| buf[(x, y)].symbol().to_string()).collect();
            eprintln!("{row}");
        }
    }
    let rect_of = |id| a.outer.iter().find(|(i, _)| *i == id).unwrap().1;
    let head = |r: Rect| (r.x + 1..r.right() - 1).map(|x| buf[(x, r.y)].symbol().to_string()).collect::<String>();
    for (key, name, ids) in a.tile_groups() {
        if ids.len() == 1 {
            assert!(head(rect_of(ids[0])).contains("bro-cli"), "{name}: a lone tile names its project itself");
            continue;
        }
        let color = a.project_color(&key);
        // The frame is the bounding box of the group's panes grown by one cell: a rule along the top, a gutter elsewhere.
        let x0 = ids.iter().map(|&id| rect_of(id).x).min().unwrap() - 1;
        let y0 = ids.iter().map(|&id| rect_of(id).y).min().unwrap() - 1;
        let x1 = ids.iter().map(|&id| rect_of(id).right()).max().unwrap();
        let y1 = ids.iter().map(|&id| rect_of(id).bottom()).max().unwrap();
        assert_eq!(buf[(x0, y0)].symbol(), "─", "{name}: the rule starts at the frame's corner");
        assert_eq!(buf[(x0, y0 + 1)].symbol(), " ", "{name}: no second border beside the sessions'");
        let title: String = (x0 + 2..x1).map(|x| buf[(x, y0)].symbol().to_string()).collect();
        assert!(title.contains(&format!("● {name}")), "{name}: title in {title:?}");
        assert_eq!(buf[(x0, y0)].fg, color, "{name}: the active group's rule is in its project's color");
        // No other session sits inside this frame.
        let frame = Rect { x: x0, y: y0, width: x1 - x0 + 1, height: y1 - y0 + 1 };
        for (id, r) in &a.outer {
            assert_eq!(frame.contains(r.as_position()), ids.contains(id), "{name}: only its own sessions inside");
        }
        for &id in &ids {
            assert!(!head(rect_of(id)).contains("bro-cli-v2 ·"), "{name}: a head inside repeats the project");
        }
    }

    // the demo's sessions each differ: no frames, every tile says what it is
    let mut a = app(true);
    a.run_act(Act::TileAll);
    let groups = a.tile_groups();
    assert!(groups.iter().all(|(_, _, ids)| ids.len() == 1));
    let s = shot(&mut a, "tiled-project-groups");
    for (_, label, _) in &groups {
        assert!(!s.contains(&format!("● {label}")), "{label}: no frame for a lone tile: {s}");
    }
}

#[test]
fn ctrl_w_closes_individual_sessions_and_preserves_other_panes() {
    let mut a = app(true);
    let id = a.focused().unwrap();
    a.panes.get_mut(&id).unwrap().as_term().unwrap().demo_activity = Some(Activity::Idle);
    let before = a.panes.len();
    let tabs = a.tabs.len();
    let sibling = a.tabs[a.cur].root.leaf_ids().into_iter().find(|pane| *pane != id).unwrap();
    key(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(!a.panes.contains_key(&id));
    assert!(a.panes.contains_key(&sibling));
    assert_eq!(a.panes.len(), before - 1);
    assert_eq!(a.tabs.len(), tabs, "the surviving split keeps its tab");
    assert_eq!(a.focused(), Some(sibling));
    a.panes.get_mut(&sibling).unwrap().as_term().unwrap().demo_activity = Some(Activity::Idle);
    key(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!(a.tabs.len(), tabs - 1, "closing the last pane removes its tab");
    assert!(!a.quit);
    while let Some(id) = a.focused() {
        a.panes.get_mut(&id).unwrap().as_term().unwrap().demo_activity = Some(Activity::Idle);
        key(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    }
    assert!(a.tabs.is_empty() && a.panes.is_empty());
    assert!(!a.quit, "closing the last session leaves the workspace open");
}

#[test]
fn ctrl_w_uses_the_existing_busy_session_confirmation() {
    let mut a = app(true);
    let id = a.focused().unwrap();
    a.panes.get_mut(&id).unwrap().as_term().unwrap().demo_activity = Some(Activity::Working);
    key(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(matches!(a.overlay, Overlay::Confirm(_)));
    assert!(a.panes.contains_key(&id));
    key(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
    assert!(!a.panes.contains_key(&id));
    assert!(!a.quit);
}

#[cfg(windows)]
#[test]
#[ignore = "spawns short-lived local processes in ConPTY; no accounts or network"]
fn conpty_process_exit_removes_agent_and_shell_tabs_without_output_eof() {
    use crate::panes::term::{Spawn, Term};
    for harness in [Some(bro_core::Harness::Claude), None] {
        let mut a = app(true);
        let dir = tempfile::tempdir().unwrap();
        let survivor = a.focused().unwrap();
        let mut meta = a.panes[&survivor].as_term_ref().unwrap().meta.clone();
        meta.sid = uuid::Uuid::new_v4().to_string();
        meta.cwd = dir.path().to_path_buf();
        meta.harness = harness;
        meta.route_id = None;
        meta.cleanup.clear();
        let spawn = Spawn {
            program: "powershell.exe".into(),
            args: vec!["-NoLogo".into(), "-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), "Write-Output 'boom: no daemon'; Start-Sleep -Milliseconds 300; exit 7".into()],
            env: ["HOME", "USERPROFILE", "BRO_DIR", "CLAUDE_POOL_DIR", "BRO_CODEX_PROFILES_DIR"].into_iter()
                .map(|name| (name.into(), dir.path().to_string_lossy().into_owned())).collect(),
            ..Spawn::default()
        };
        let before = a.tabs.len();
        let id = a.new_tab(Box::new(Term::new(meta, spawn, a.svc.clone())));
        a.start_now(id);
        // The exited process must be noticed even after switching to another tab.
        a.focus_pane(survivor);
        let deadline = Instant::now() + Duration::from_secs(4);
        while a.panes.contains_key(&id) && Instant::now() < deadline {
            a.handle(Event::Tick);
            a.after_events();
            std::thread::sleep(Duration::from_millis(25));
        }
        let removed = !a.panes.contains_key(&id);
        let tabs = a.tabs.len();
        let focus = a.focused();
        let toasts: Vec<String> = a.toasts.items.iter().map(|t| t.text.clone()).collect();
        a.shutdown();
        assert!(removed, "an exited {harness:?} process must not wait for ConPTY output EOF");
        assert!(toasts.iter().any(|t| t.contains("exited: boom: no daemon")), "a quick failure says why: {toasts:?}");
        assert_eq!(tabs, before);
        assert_eq!(focus, Some(survivor));
    }
}

/// The welcome screen's world turns above the logo when the screen has the room, and gives way when it hasn't.
#[test]
fn welcome_world_shows_above_the_logo_when_there_is_room() {
    let mut a = app(false);
    let tall = draw(&mut a);
    let rows: Vec<&str> = tall.lines().collect();
    let logo = rows.iter().position(|r| r.contains("██████╗")).expect("logo");
    let dense = ["==", "++", "**", "%%", "##", "00", "oo", "OO", "xx"];
    let above = rows[..logo].iter().filter(|r| dense.iter().any(|d| r.contains(d))).count();
    assert!(above >= 8, "a world over the logo\n{tall}");
    // a short screen keeps the logo and the keys, no world
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, 30)).expect("backend");
    term.draw(|f| a.draw(f)).expect("draw");
    let short = testkit::dump(term.backend().buffer());
    let rows: Vec<&str> = short.lines().collect();
    let logo = rows.iter().position(|r| r.contains("██████╗")).expect("logo on a short screen");
    assert!(rows[..logo].iter().all(|r| !r.contains("OOO") && !r.contains("###")), "{short}");
    assert!(short.contains("to launch your first agent"), "{short}");
}

#[test]
fn welcome_screen() {
    let mut a = app(false);
    let s = shot(&mut a, "welcome");
    assert!(s.contains("██████╗"), "logo\n{s}");
    assert!(s.contains("to launch your first agent"), "{s}");
    assert!(s.contains("alt+n"), "{s}");
    assert!(!s.contains("+ new session"), "the strip above usage replaced the row
{s}");
    assert!(s.contains("bro-cli-v2") && s.contains("justgains"), "past sessions grouped by project even with nothing live
{s}");
    assert!(!s.contains("↺"), "no past-count glyphs
{s}");
}

/// "Did you know?" sits under the welcome screen's keys: the first tip in tests, `]` and `[` move through them (round
/// the ends), and so do a click on its arrows or on the tip, and the wheel over it.
#[test]
fn welcome_tips_move_by_hand() {
    let mut a = app(false);
    let tips = a.tip_list();
    let n = tips.len();
    let s = draw(&mut a);
    assert!(s.contains("Did you know?") && s.contains(&format!("1/{n}")), "{s}");
    assert!(s.contains("Ctrl + click") && s.contains(tips[0].title), "{s}");
    let tip_row = s.lines().position(|l| l.contains("Did you know?")).expect("tip");
    let keys_row = s.lines().position(|l| l.contains("command palette: every action")).expect("keys");
    assert!(tip_row > keys_row, "under the keys\n{s}");
    key(&mut a, KeyCode::Char(']'), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains(tips[1].title) && s.contains(&format!("2/{n}")), "{s}");
    key(&mut a, KeyCode::Char('['), KeyModifiers::NONE);
    key(&mut a, KeyCode::Char('['), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains(tips[n - 1].title), "back past the first: the last\n{s}");
    let at = |a: &App, by: i32| a.tip_hits.iter().find(|h| h.1 == by).map(|h| h.0).expect("target");
    let press = |a: &mut App, kind, r: Rect| a.mouse(MouseEvent { kind, column: r.x, row: r.y, modifiers: KeyModifiers::NONE });
    let on = at(&a, 1);
    press(&mut a, MouseEventKind::Down(MouseButton::Left), on);
    assert_eq!(a.tips.index, 0, "the › arrow: on round the end");
    draw(&mut a);
    let back = at(&a, -1);
    press(&mut a, MouseEventKind::Down(MouseButton::Left), back);
    assert_eq!(a.tips.index, n - 1, "the ‹ arrow");
    draw(&mut a);
    let tip = at(&a, 0);
    press(&mut a, MouseEventKind::Down(MouseButton::Left), Rect { y: tip.y + 2, ..tip });
    assert_eq!(a.tips.index, 0, "a click on the tip goes on");
    press(&mut a, MouseEventKind::ScrollDown, Rect { y: tip.y + 1, ..tip });
    assert_eq!(a.tips.index, 1, "the wheel");
    // a short screen keeps the keys and leaves the tip out
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, 26)).expect("backend");
    term.draw(|f| a.draw(f)).expect("draw");
    let short = testkit::dump(term.backend().buffer());
    assert!(short.contains("command palette: every action") && !short.contains("Did you know?"), "{short}");
    assert!(a.tip_hits.is_empty(), "nothing to click when it isn't drawn");
}

#[test]
fn sidebar_with_three_projects() {
    let mut a = app(true);
    a.run_act(Act::FocusSidebar);
    let s = shot(&mut a, "sidebar-demo");
    for p in ["bro-cli-v2", "justgains", "terminal"] {
        assert!(s.contains(p), "project {p} missing\n{s}");
    }
    assert!(s.contains("+ New session") && s.contains("All sessions") && s.contains("↻ Continue"), "session actions
{s}");
    assert!(s.contains("usage left"), "{s}");
    assert!(!s.contains("+ new  alt+n"), "no tab bar\n{s}");
    assert!(!s.contains("port 3458"), "proxy line hidden while usage is collapsed
{s}");
    a.usage_expanded = true;
    let s = draw(&mut a);
    assert!(s.contains("proxy") && s.contains("port 3458"), "{s}");
    assert!(s.contains("phone") && s.contains("port 10001") && s.contains("3 connected"), "{s}");
    a.usage_expanded = false;
    assert!(s.contains("work · opus-5") && !s.contains("claude · work"), "pane title without the agent word
{s}");
    // the live sessions are numbered for alt+1..9
    let order = crate::sidebar::live_order(&a.live_infos(), &a.past_infos(), &a.open_infos());
    assert_eq!(order.len(), 5);
}

#[test]
fn the_session_counter_adds_up_every_session_over_proxy_and_phone() {
    let mut a = app(true);
    assert_eq!(a.sidebar_model().tally, super::side_view::Tally { total: 5, working: 1, blocked: 1, done: 1 });
    let s = draw(&mut a);
    assert!(!s.contains("5 running"), "with proxy and phone: only while usage is expanded\n{s}");
    a.usage_expanded = true;
    let s = shot(&mut a, "sidebar-session-counter");
    let at = |what: &str| s.lines().position(|l| l.contains(what)).unwrap_or_else(|| panic!("{what} missing\n{s}"));
    assert_eq!(at("5 running · ") + 1, at("port 3458"), "the counter sits right over the proxy\n{s}");
    assert!(s.contains("●1 ✓1"), "one needs you, one is done\n{s}");
    // a click lists every one of them
    let r = a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::Sessions).then_some(*r)).expect("the counter is a click target");
    click_at(&mut a, r, MouseButton::Left);
    assert!(matches!(&a.overlay, Overlay::Sessions(v) if v.entries.len() == 5), "the list of every session");
    // with none running it says so, and a click starts one
    let mut a = app(false);
    a.usage_expanded = true;
    assert!(draw(&mut a).contains("none running"));
    let r = a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::Sessions).then_some(*r)).unwrap();
    click_at(&mut a, r, MouseButton::Left);
    assert!(matches!(a.overlay, Overlay::Launcher(_)));
}

#[test]
fn all_sessions_closes_the_chosen_row_and_returns_after_confirmation() {
    use crate::session_list::{Filter, Outcome, State};
    let mut a = app(true);
    a.open_session_list();
    let Overlay::Sessions(v) = &a.overlay else { panic!() };
    let idle = v.entries.iter().find(|e| e.state == State::Idle).unwrap().pane;
    let asking = v.entries[0].pane;
    let count = v.entries.len();
    let mut repeated = KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE);
    repeated.kind = crossterm::event::KeyEventKind::Repeat;
    a.key(repeated);
    assert!(a.session_list_open() && a.session_list_entries().len() == count);
    a.session_list_outcome(Outcome::CloseSession(idle));
    assert!(!a.panes.contains_key(&idle));
    assert!(a.session_list_open());
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    key(&mut a, KeyCode::Char('n'), KeyModifiers::NONE);
    key(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(matches!(&a.overlay, Overlay::Confirm(c) if matches!(c.action, super::overlays::ConfirmAction::CloseFromList(id, _) if id == asking)));
    assert!(draw(&mut a).contains("All sessions"), "the list stays under the dialog");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    let Overlay::Sessions(v) = &a.overlay else { panic!("cancel returns to the list") };
    assert_eq!((v.sel, v.filter, v.query.as_str()), (Some(asking), Filter::NeedsYou, "n"));
    assert_eq!(v.entries.len(), count - 1);
    key(&mut a, KeyCode::Delete, KeyModifiers::NONE);
    a.handle(Event::Navigate(true));
    assert!(a.session_list_open() && a.panes.contains_key(&asking), "Back cancels the dialog");
    key(&mut a, KeyCode::Delete, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::Confirm(_)));
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let Overlay::Sessions(v) = &a.overlay else { panic!("confirm returns to the list") };
    assert_eq!((v.sel, v.filter, v.query.as_str()), (None, Filter::NeedsYou, "n"));
    assert_eq!(v.entries.len(), count - 2);
    assert!(!a.panes.contains_key(&asking));
    key(&mut a, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert!(a.session_list_open(), "an empty selection closes nothing");
}

#[test]
fn all_sessions_lists_every_session_opens_one_and_comes_back() {
    use crate::session_list::{Filter, State};
    let mut a = app(true);
    let on = a.focused().unwrap();
    key(&mut a, KeyCode::Char('0'), KeyModifiers::ALT);
    a.record_view();
    let Overlay::Sessions(v) = &a.overlay else { panic!("alt+0 lists every session") };
    assert_eq!(v.entries.len(), 5);
    assert_eq!(v.sel, Some(on), "the keys start on the session you were on");
    assert!(v.entries.windows(2).all(|w| w[0].state <= w[1].state), "the ones that need you first");
    assert_eq!(v.entries[0].state, State::NeedsYou);
    let s = shot(&mut a, "all-sessions");
    assert!(s.contains("All sessions") && s.contains("All 5") && s.contains("Needs you 1") && s.contains("type to search"), "{s}");
    assert_eq!(a.strip.height, 0, "the list has no session tabs over it");
    // only the ones that need you, then that one opened on its own
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    let Overlay::Sessions(v) = &a.overlay else { panic!("the list stays open") };
    assert_eq!((v.filter, v.view().len()), (Filter::NeedsYou, 1));
    let asking = v.sel.unwrap();
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    a.record_view();
    assert!(!a.overlay.is_open());
    assert_eq!(a.focused(), Some(asking));
    assert!(!a.stacked(), "on its own");
    // its tabs lead with the way back
    assert!(a.list_back());
    let s = draw(&mut a);
    assert!(s.contains("← All"), "{s}");
    let back = a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::Sessions).then_some(*r)).expect("the back arrow is a click target");
    click_at(&mut a, back, MouseButton::Left);
    let Overlay::Sessions(v) = &a.overlay else { panic!("back on the list") };
    assert_eq!((v.filter, v.sel), (Filter::NeedsYou, Some(asking)), "as you left it, on the row you opened");
    // esc closes it, back where you were; the mouse's back button returns to it
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!a.overlay.is_open());
    assert_eq!(a.focused(), Some(asking));
    a.record_view();
    a.handle(Event::Navigate(true));
    assert!(a.session_list_open(), "back to the list");
    // a click on a row picks it; again opens it
    draw(&mut a);
    let Overlay::Sessions(v) = &mut a.overlay else { panic!() };
    v.set_filter(Filter::All);
    let other = v.entries.iter().map(|e| e.pane).find(|p| *p != asking).unwrap();
    assert_eq!(v.pick(other), crate::session_list::Outcome::None);
    let o = v.pick(other);
    a.session_list_outcome(o);
    assert_eq!(a.focused(), Some(other));
    assert!(a.list_back());
    // going elsewhere by a key leaves the way back behind
    key(&mut a, KeyCode::Char('0'), KeyModifiers::ALT);
    assert!(a.session_list_open());
    key(&mut a, KeyCode::Char('1'), KeyModifiers::ALT);
    assert!(!a.overlay.is_open(), "alt+1 goes to the first session, leaving the list");
    // typing searches; with the last session closed the list closes too
    key(&mut a, KeyCode::Char('0'), KeyModifiers::ALT);
    for c in "zzzz".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    let s = draw(&mut a);
    assert!(s.contains("No session matches that search"), "{s}");
    let ids: Vec<_> = a.panes.keys().copied().collect();
    for id in ids {
        a.close(id);
    }
    draw(&mut a);
    assert!(!a.overlay.is_open(), "nothing left to list");
}

#[test]
fn session_nav_new_session_uses_the_picked_project_and_back_preserves_the_list() {
    use crate::launcher::Hit;
    use crate::session_list::Filter;
    let (mut a, rx) = usage_launch_app();
    let all = |a: &App| a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::Scope(super::project_tabs::StripTab::All)).then_some(*r)).unwrap();
    let new = |a: &App| a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::Launcher).then_some(*r)).unwrap();
    let id = session_in(&a, "justgains");
    let root = a.panes[&id].as_term_ref().unwrap().meta.project.root.clone();
    let before = a.focused();
    let screen = draw_buf(&mut a, 80, 24);
    assert!(testkit::dump(&screen).contains("+ New session") && testkit::dump(&screen).contains("All sessions"));
    let button = all(&a);
    click_at(&mut a, button, MouseButton::Left);
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    for c in "gains".chars() { key(&mut a, KeyCode::Char(c), KeyModifiers::NONE); }
    for width in [80, 60, 160] {
        draw_buf(&mut a, width, 24);
        let Overlay::Sessions(v) = &a.overlay else { panic!("list") };
        assert_eq!((v.filter, v.query.as_str(), v.sel), (Filter::NeedsYou, "gains", Some(id)));
        if width == 80 {
            key(&mut a, KeyCode::Char('n'), KeyModifiers::ALT);
        } else {
            let r = new(&a);
            click_at(&mut a, r, MouseButton::Left);
        }
        let frame = testkit::dump(&draw_buf(&mut a, width, 24));
        let Overlay::Launcher(l) = &a.overlay else { panic!("launcher") };
        assert_eq!(l.dir, root);
        for label in ["Harness", "Providers", "Launch", "justgains"] { assert!(frame.contains(label), "{label} at {width}\n{frame}"); }
        assert!(l.hits.iter().any(|(_, h)| *h == Hit::Project));
        assert_eq!(l.hits.iter().filter(|(_, h)| matches!(h, Hit::Harness(_))).count(), bro_core::Harness::ALL.len());
        assert!(l.hits.iter().any(|(_, h)| *h == Hit::Orchestrator));
        if width == 80 {
            key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
        } else if width == 60 {
            let r = all(&a);
            click_at(&mut a, r, MouseButton::Left);
        } else {
            key(&mut a, KeyCode::Char('0'), KeyModifiers::ALT);
        }
        assert_eq!(a.focused(), before);
    }
    let Overlay::Sessions(v) = &a.overlay else { panic!("back to list") };
    assert_eq!((v.filter, v.query.as_str(), v.sel), (Filter::NeedsYou, "gains", Some(id)));
    a.session_list_outcome(crate::session_list::Outcome::New);
    crate::testkit::snapshot("new-session-narrow", 80, 24, |f| a.draw(f));
    let Overlay::Launcher(l) = &a.overlay else { panic!() };
    let button = l.hits.iter().find_map(|(r, h)| (*h == Hit::Launch && r.width > 20).then_some(*r)).unwrap();
    click_at(&mut a, button, MouseButton::Left);
    let launch = usage_launch_result(&rx);
    assert_eq!(launch.spec.cwd, root);
    assert_eq!(launch.place, Place::Tab);
    let n = a.panes.len();
    a.handle(Event::Launched(launch));
    assert_eq!(a.panes.len(), n + 1);
    assert!(!a.overlay.is_open());
}

#[test]
fn session_nav_full_width_expands_the_selected_terminal_and_switches_back_to_tiles() {
    let mut a = app(true);
    a.open_session_list();
    key(&mut a, KeyCode::End, KeyModifiers::NONE);
    let selected = a.overlay.visible_session_list().unwrap().sel.unwrap();
    key(&mut a, KeyCode::Char('f'), KeyModifiers::CONTROL);
    assert!(a.full_width && a.tile_all && !a.overlay.is_open());
    assert_eq!(a.focused(), Some(selected));
    let screen = shot(&mut a, "all-sessions-full-width");
    assert!(screen.contains("Grid") && screen.contains("justgains"), "{screen}");
    assert_eq!(a.outer.len(), a.stack.len());
    assert_eq!(a.inner.len(), 1);
    assert_eq!(a.inner[0].0, selected);
    assert!(a.outer.iter().all(|(id, r)| r.width == a.body.width && (*id == selected || r.height == 1)));
    let (next, row) = *a.outer.iter().find(|(id, _)| *id != selected).unwrap();
    click_at(&mut a, row, MouseButton::Left);
    draw(&mut a);
    assert_eq!(a.focused(), Some(next));
    assert_eq!(a.inner[0].0, next);
    assert!(!a.side_hits.iter().any(|(_, h)| matches!(h, SideHit::SessionLayout)), "one switch: the one over the sessions");
    let toggle = a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::SessionsAs(bro_core::config::SessionsView::Grid)).then_some(*r)).unwrap();
    click_at(&mut a, toggle, MouseButton::Left);
    draw(&mut a);
    assert!(!a.full_width && a.tile_all);
    assert_eq!(a.focused(), Some(next));
    assert_eq!(a.inner.len(), a.stack.len());
}

/// Session `id` last said something `hours` ago.
fn used_ago(a: &mut App, dir: &std::path::Path, id: PaneId, hours: i64) {
    let at = (chrono::Utc::now() - chrono::Duration::hours(hours)).to_rfc3339();
    let file = dir.join(format!("{id}.jsonl"));
    let line = serde_json::json!({"type":"assistant","timestamp":at,"message":{"id":"m","stop_reason":"end_turn","content":[{"type":"text","text":"Done."}]}});
    std::fs::write(&file, format!("{line}\n")).unwrap();
    let t = a.panes.get_mut(&id).unwrap().as_term().unwrap();
    t.demo_activity = Some(Activity::Idle);
    t.set_insights(crate::panes::insights::Insights::from_transcript(bro_core::Harness::Claude, &file, None));
    a.touched.remove(&id);
}

#[test]
fn all_sessions_shows_the_ones_used_lately_listed_and_live() {
    use bro_core::config::{Recency, SessionsView};
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(true);
    let ids: Vec<PaneId> = a.sidebar_model().ordered().map(|l| l.pane).collect();
    for (id, hours) in ids.iter().zip([1, 5, 30, 100, 200]) {
        used_ago(&mut a, dir.path(), *id, hours);
    }
    let hit = |a: &App, want: fn(&SideHit) -> bool| a.side_hits.iter().find_map(|(r, h)| want(h).then_some(*r));
    a.focus_pane(ids[0]);
    a.open_sessions();
    key(&mut a, KeyCode::Left, KeyModifiers::NONE);
    let Overlay::Sessions(v) = &a.overlay else { panic!("the list, until you pick another view") };
    assert_eq!((v.within, v.view().len(), v.older()), (Recency::Week, 4, 1));
    assert_eq!(a.svc.settings().sessions_within, Recency::Week, "kept for next time");
    a.set_within(Recency::H8);
    let s = shot(&mut a, "all-sessions-lately");
    assert!(s.contains("All 2") && s.contains("3 older sessions") && s.contains("last used more than 8 hours ago"), "{s}");

    // the same two, live; All sessions opens this way from now on
    key(&mut a, KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert!(!a.overlay.is_open() && a.live_all());
    assert_eq!(a.stack, ids[..2]);
    let s = shot(&mut a, "all-sessions-lately-live");
    assert!(s.contains("2 of 5 sessions") && s.contains("Full width"), "{s}");
    assert_eq!(a.svc.settings().sessions_view, SessionsView::Grid);
    // the list again takes a second All sessions, and is what it opens then
    a.open_sessions();
    assert!(a.session_list_open());
    assert_eq!(a.svc.settings().sessions_view, SessionsView::List);
    a.show_sessions_as(SessionsView::Grid);
    a.show_project_tiles(&a.panes[&ids[0]].as_term_ref().unwrap().meta.project.key.clone(), None);
    assert!(!a.live_all());
    a.open_sessions();
    assert!(a.live_all() && !a.overlay.is_open(), "from a project: the live view you last picked");

    // a time picked over them; a session you go to joins them, as used just now
    draw(&mut a);
    let r = hit(&a, |h| matches!(h, SideHit::Within(Recency::H4))).expect("the time filter is over the sessions");
    click_at(&mut a, r, MouseButton::Left);
    assert_eq!(a.stack, ids[..1]);
    a.go_session(ids[3]);
    assert_eq!((a.stack.clone(), a.focused()), (vec![ids[0], ids[3]], Some(ids[3])));
    draw(&mut a);
    assert_eq!(a.stack, [ids[0], ids[3]], "and stays");
    // one that starts working comes back by itself; going quiet it leaves, unless you're in it
    a.panes.get_mut(&ids[4]).unwrap().as_term().unwrap().demo_activity = Some(Activity::Working);
    draw(&mut a);
    assert_eq!(a.stack, [ids[0], ids[3], ids[4]]);
    a.panes.get_mut(&ids[4]).unwrap().as_term().unwrap().demo_activity = Some(Activity::Idle);
    draw(&mut a);
    assert_eq!(a.stack, [ids[0], ids[3]]);
    used_ago(&mut a, dir.path(), ids[3], 100);
    draw(&mut a);
    assert_eq!((a.stack.len(), a.focused()), (2, Some(ids[3])), "the one you're in stays");
    // closing down to one keeps the view: there are older ones behind the filter
    a.close(ids[3]);
    assert!(a.live_all());
    assert_eq!(a.stack, ids[..1]);
    // none left: it says so, and one click brings the rest back
    used_ago(&mut a, dir.path(), ids[0], 20);
    a.set_within(Recency::H4);
    assert!(a.stack.is_empty() && a.focused().is_none());
    let s = shot(&mut a, "all-sessions-quiet");
    assert!(s.contains("No sessions used in the last 4 hours") && s.contains("4 older sessions · last used more than 4 hours ago"), "{s}");
    let r = a.side_hits.iter().rev().find_map(|(r, h)| matches!(h, SideHit::Within(Recency::All)).then_some(*r)).unwrap();
    click_at(&mut a, r, MouseButton::Left);
    assert_eq!(a.stack.len(), 4);
    // project tiles are the project's own, whatever the time
    a.set_within(Recency::H4);
    let key_of = a.panes[&ids[0]].as_term_ref().unwrap().meta.project.key.clone();
    assert!(a.show_project_tiles(&key_of, None));
    assert!(a.stack.contains(&ids[0]));
}

#[test]
fn opening_a_session_counts_as_using_it() {
    use bro_core::config::Recency;
    let dir = tempfile::tempdir().unwrap();
    let mut a = app(true);
    a.show_all_tiles();
    let ids = a.stack.clone();
    for id in &ids {
        used_ago(&mut a, dir.path(), *id, 60);
    }
    used_ago(&mut a, dir.path(), ids[1], 1);
    a.set_within(Recency::H24);
    assert_eq!(a.stack, [ids[1]]);
    // resumed from days ago, by you: there. The same one picked up from the server that kept it: not
    let meta = a.panes[&ids[0]].as_term_ref().unwrap().meta.clone();
    let quiet = a.open_quietly(Box::new(crate::panes::term::Term::fixed(meta.clone(), "", a.svc.clone())));
    used_ago(&mut a, dir.path(), quiet, 60);
    draw(&mut a);
    assert!(!a.stack.contains(&quiet));
    let mine = a.open(Box::new(crate::panes::term::Term::fixed(meta, "", a.svc.clone())), Place::Tab);
    let at = a.touched[&mine];
    used_ago(&mut a, dir.path(), mine, 60);
    a.touched.insert(mine, at);
    draw(&mut a);
    assert!(a.stack.contains(&mine) && a.stack.len() == 2);
    assert_eq!(a.focused(), Some(mine));
}

/// Restarting bro picks every session up again. None of them was used by that.
#[test]
fn sessions_picked_up_after_a_restart_are_as_old_as_they_were() {
    use crate::panes::term::host_tests::{connect, meta, server, shell};
    let mut a = app(false);
    let dir = server();
    a.svc.set_host_for_test(Some(connect(dir.path())));
    let (tx, _rx) = std::sync::mpsc::channel();
    for harness in [None, Some(bro_core::Harness::Pi)] {
        // (started 90 seconds ago; the agent has said nothing yet)
        let mut term = crate::panes::term::Term::new(crate::panes::term::Meta { harness, ..meta(&a.svc) }, shell(), a.svc.clone());
        term.ensure_started(24, 80, crate::pane::Waker::new(1, tx.clone()));
        assert!(term.hosted());
        // (its first prompt, or a busy machine prints that after the restart, and that is using it)
        let until = Instant::now() + Duration::from_secs(20);
        while !term.screen_rows().join("\n").contains(['>', '$', '#']) {
            assert!(Instant::now() < until, "no prompt: {:?}", term.screen_rows());
            std::thread::sleep(Duration::from_millis(20));
        }
        term.detach();
    }
    let client = connect(dir.path());
    a.svc.set_host_for_test(Some(client.clone()));
    let before = a.panes.len();
    a.reattach_sessions();
    assert_eq!(a.panes.len(), before + 2);
    assert!(a.touched.is_empty(), "nobody opened them");
    draw(&mut a);
    let ages: Vec<u64> = a.sidebar_model().live.iter().map(|l| a.updated_secs(l.pane, crate::util::now_ms())).collect();
    assert!(ages.len() == 2 && ages.iter().all(|s| *s >= 85), "{ages:?}");
    // going to one is using it
    let id = a.sidebar_model().live[0].pane;
    a.touched.insert(id, Instant::now());
    assert!(a.updated_secs(id, crate::util::now_ms()) < 5);
    client.shutdown(Duration::from_secs(5));
}

#[test]
fn launcher_open() {
    let mut a = app(true);
    key(&mut a, KeyCode::Char('n'), KeyModifiers::ALT);
    assert!(matches!(a.overlay, Overlay::Launcher(_)));
    let s = shot(&mut a, "launcher");
    assert!(s.contains("provider…") && s.contains("connected") && s.contains("Claude pool") && s.contains("OpenRouter"), "{s}");
    assert!(!s.contains("recent") && !s.contains("your logins"), "the main providers come first, under no heading\n{s}");
    assert!(!s.contains("model…"), "no model list for your own login\n{s}");
    // → codex tab, then openrouter shows its model list beside the run-on list (typing goes to the project
    // picker now, "type a project", so the arrows pick it)
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert!(draw(&mut a).contains("team"));
    for _ in 0..20 {
        // the run-on cursor (▌) on openrouter's row (the sidebar has an "openrouter" session too)
        if draw(&mut a).contains("▌ ⇉ OpenRouter") {
            break;
        }
        key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    }
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let s = shot(&mut a, "launcher-openrouter");
    assert!(s.contains("moonshotai/kimi-k2.7-code") && s.contains("262k"), "{s}");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::None));
}

#[test]
fn usage_view() {
    let mut a = app(true);
    key(&mut a, KeyCode::Char('u'), KeyModifiers::ALT);
    let s = shot(&mut a, "usage");
    assert!(s.contains("USAGE"), "{s}");
    assert!(s.contains("claude:work") && s.contains("58%") && s.contains("resets in"), "{s}");
    assert!(s.contains("≈"), "capped headroom\n{s}");
    assert!(s.contains("large task"), "{s}");
    // alt+u again goes back
    let before = a.cur;
    key(&mut a, KeyCode::Char('u'), KeyModifiers::ALT);
    assert_ne!(a.cur, before);
}

#[test]
fn proxy_view() {
    let mut a = app(true);
    key(&mut a, KeyCode::Char('y'), KeyModifiers::ALT);
    let s = shot(&mut a, "proxy");
    assert!(s.contains("PROXY") && s.contains(":3458"), "{s}");
    assert!(s.contains("r-7f3a") && s.contains("claude pool"), "{s}");
    assert!(s.contains("429") && s.contains("200"), "{s}");
    assert!(s.contains("claude pool") && s.contains("cooling"), "pool section
{s}");
}

#[test]
fn bridge_view() {
    let mut a = app(true);
    key(&mut a, KeyCode::Char('g'), KeyModifiers::ALT);
    let s = shot(&mut a, "bridge");
    assert!(s.contains("BRIDGE") && s.contains("3 clients"), "{s}");
    assert!(s.contains("••••••••e4b8"), "token masked\n{s}");
    assert!(!s.contains("demo-9f3a7c21e4b8"), "token hidden\n{s}");
    assert!(s.contains("scan to pair"), "{s}");
    key(&mut a, KeyCode::Char('r'), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains("demo-9f3a7c21e4b8"), "{s}");
}

#[test]
fn profiles_view() {
    let mut a = app(true);
    key(&mut a, KeyCode::Char('o'), KeyModifiers::ALT);
    key(&mut a, KeyCode::Char('j'), KeyModifiers::NONE);
    key(&mut a, KeyCode::Char('d'), KeyModifiers::NONE);
    let s = shot(&mut a, "profiles");
    assert!(s.contains("Profiles · Claude, Codex and Gemini") && s.contains("claude:personal"), "{s}");
    assert!(s.contains("Remove claude:personal?") && s.contains("accounts"), "confirm names the dir\n{s}");
}

#[test]
fn help_overlay() {
    let mut a = app(true);
    key(&mut a, KeyCode::F(1), KeyModifiers::NONE);
    let s = shot(&mut a, "help");
    assert!(s.contains("SESSIONS") && s.contains("launch an agent session"), "{s}");
    assert!(s.contains("alt+n") && s.contains("ctrl+space"), "{s}");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::None));
}

#[test]
fn palette_runs_actions_and_previews_themes() {
    let mut a = app(true);
    key(&mut a, KeyCode::Char('p'), KeyModifiers::ALT);
    for c in "theme ocean".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    assert_eq!(a.theme.name, "ocean", "live preview");
    let _ = shot(&mut a, "palette");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(a.theme.name, crate::theme::DEFAULT, "restored on esc");
}

#[test]
fn sidebar_typing_filters_immediately_and_keeps_selecting_the_first_project() {
    use crate::sidebar::Row;
    let mut a = app(true);
    let focused = a.focused();
    a.run_act(Act::FocusSidebar);
    key(&mut a, KeyCode::End, KeyModifiers::NONE);
    a.side_scroll = 10;
    a.side_manual_scroll = true;
    for c in "JuSt".chars() {
        key(&mut a, KeyCode::Char(c), if c.is_uppercase() { KeyModifiers::SHIFT } else { KeyModifiers::NONE });
        let rows = a.rows();
        let first = rows.iter().position(|r| matches!(r, Row::Project { .. })).unwrap();
        assert_eq!(a.side_sel, first);
        assert_eq!(a.side_scroll, 0);
        assert!(!a.side_manual_scroll);
    }
    assert_eq!(a.side.filter, "JuSt");
    assert!(matches!(&a.rows()[a.side_sel], Row::Project { name, root, .. } if name == "justgains" && Some(root.clone()) == a.preferred_dir()));
    assert_eq!(a.focused(), focused, "filtering must not switch terminals");
    assert!(matches!(a.overlay, Overlay::None));
    assert!(draw(&mut a).contains("/ JuSt▏"));
    key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    assert!(matches!(&a.rows()[a.side_sel], Row::Live { .. }));
    key(&mut a, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(a.side.filter, "JuS");
    assert!(matches!(&a.rows()[a.side_sel], Row::Project { name, .. } if name == "justgains"));
    for c in "zzz".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    assert!(a.rows().is_empty());
    assert!(draw(&mut a).contains("nothing matches"));
    key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.side_focus && a.side_sel == 0);
    for _ in 0..3 {
        key(&mut a, KeyCode::Backspace, KeyModifiers::NONE);
    }
    assert!(matches!(&a.rows()[a.side_sel], Row::Project { name, .. } if name == "justgains"));
}

#[test]
fn sidebar_letters_and_punctuation_are_filter_text() {
    let mut a = app(true);
    let panes = a.panes.len();
    let projects = a.open_projects.roots.clone();
    a.run_act(Act::FocusSidebar);
    let text = "jkgGh l+frcxns? 世界";
    for c in text.chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    assert_eq!(a.side.filter, text);
    assert!(a.side_focus && a.side_filtering);
    assert_eq!(a.panes.len(), panes);
    assert_eq!(a.open_projects.roots, projects);
    assert!(a.renaming.is_none() && matches!(a.overlay, Overlay::None));
}

#[test]
fn sidebar_filter_selects_a_project_below_a_matching_orchestrator() {
    use crate::sidebar::Row;
    let mut a = app(true);
    let id = a.focused().unwrap();
    let t = a.panes.get_mut(&id).unwrap().as_term().unwrap();
    t.meta.orchestrator = true;
    t.meta.name = Some("just orchestrator".into());
    t.meta.project = crate::panes::term::orchestrator_project(&bro_core::orchestrator::workspace());
    a.run_act(Act::FocusSidebar);
    a.paste("just\n");
    assert_eq!(a.side.filter, "just");
    assert!(matches!(&a.rows()[0], Row::Live { info, .. } if info.orchestrator));
    assert_eq!(a.side_sel, 1);
    assert!(matches!(&a.rows()[a.side_sel], Row::Project { name, .. } if name == "justgains"));
}

#[test]
fn sidebar_filter_allows_arrow_navigation_and_enter_activation() {
    use crate::sidebar::Row;
    let mut a = app(true);
    let all_rows = a.rows().len();
    a.run_act(Act::FocusSidebar);
    for c in "just".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    let Row::Live { info, .. } = a.rows()[a.side_sel].clone() else { panic!("matching live session") };
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.focused(), Some(info.pane));
    assert!(!a.side_focus && !a.side_filtering && a.side.filter.is_empty());
    assert_eq!(a.rows().len(), all_rows);
    assert!(matches!(&a.rows()[a.side_sel], Row::Live { info: selected, .. } if selected.pane == info.pane));
    assert_eq!(a.preferred_dir(), Some(info.project_root));
}

#[test]
fn sidebar_filter_clears_on_keyboard_focus_changes() {
    for (code, modifiers) in [
        (KeyCode::Tab, KeyModifiers::NONE),
        (KeyCode::Char('b'), KeyModifiers::ALT),
        (KeyCode::Char('s'), KeyModifiers::ALT),
        (KeyCode::Right, KeyModifiers::ALT),
        (KeyCode::Char('j'), KeyModifiers::ALT),
        (KeyCode::Tab, KeyModifiers::CONTROL),
        (KeyCode::Char('n'), KeyModifiers::ALT),
        (KeyCode::Char('p'), KeyModifiers::ALT),
        (KeyCode::F(1), KeyModifiers::NONE),
    ] {
        let mut a = app(true);
        draw(&mut a);
        a.run_act(Act::FocusSidebar);
        a.paste("just");
        let project = a.preferred_dir();
        key(&mut a, code, modifiers);
        assert!(a.side.filter.is_empty() && !a.side_filtering, "{code:?} {modifiers:?}");
        assert!(!a.side_focus, "{code:?} {modifiers:?}");
        if let Overlay::Launcher(l) = &a.overlay {
            assert_eq!(Some(l.dir.clone()), project, "opening a launcher keeps the filtered project");
        }
    }
}

#[test]
fn sidebar_click_focus_accepts_typing_and_wheel_keeps_the_filter() {
    let mut a = app(true);
    draw(&mut a);
    let side = a.side_area;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: side.x, row: side.y, modifiers: KeyModifiers::NONE });
    assert!(a.side_focus);
    key(&mut a, KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(a.side.filter, "j");
    a.mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: side.x + 3, row: side.y + 3, modifiers: KeyModifiers::NONE });
    assert_eq!(a.side.filter, "j");
    assert!(a.side_focus && a.side_manual_scroll);
    key(&mut a, KeyCode::Char('u'), KeyModifiers::NONE);
    assert_eq!(a.side.filter, "ju");
    assert_eq!(a.side_scroll, 0);
    assert!(!a.side_manual_scroll);
}

#[test]
fn sidebar_filtered_project_activation_clears_filter_and_keeps_its_identity() {
    use crate::sidebar::Row;
    for mouse in [false, true] {
        let mut a = app(true);
        let all_rows = a.rows().len();
        a.run_act(Act::FocusSidebar);
        a.paste("just");
        let Row::Project { key: project_key, root, .. } = a.rows()[a.side_sel].clone() else { panic!("selected project") };
        if mouse {
            draw(&mut a);
            let r = a.side_hits.iter().find_map(|(r, hit)| matches!(hit, SideHit::Row(i) if *i == a.side_sel).then_some(*r)).unwrap();
            a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
        } else {
            key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        }
        assert_eq!(a.showing_tab(), Some(super::project_tabs::StripTab::Project(project_key)), "its one session, on its own");
        assert_eq!(a.preferred_dir(), Some(root));
        assert!(!a.side_focus && !a.side_filtering && a.side.filter.is_empty());
        assert_eq!(a.rows().len(), all_rows);
    }
}

#[test]
fn sidebar_filter_clears_on_outside_clicks_and_window_blur() {
    for button in [MouseButton::Left, MouseButton::Right] {
        let mut a = app(true);
        draw(&mut a);
        a.run_act(Act::FocusSidebar);
        a.paste("just");
        draw(&mut a);
        let body = a.body;
        a.mouse(MouseEvent { kind: MouseEventKind::Moved, column: body.x + 3, row: body.y + 3, modifiers: KeyModifiers::NONE });
        assert_eq!(a.side.filter, "just", "hovering does not move keyboard focus");
        a.mouse(MouseEvent { kind: MouseEventKind::Down(button), column: body.x + 3, row: body.y + 3, modifiers: KeyModifiers::NONE });
        assert!(!a.side_focus && !a.side_filtering && a.side.filter.is_empty());
    }
    let mut a = app(true);
    a.run_act(Act::FocusSidebar);
    a.paste("just");
    a.handle(Event::Input(crossterm::event::Event::FocusLost));
    assert!(a.side.filter.is_empty() && !a.side_filtering);
}

#[test]
fn sidebar_filter_escape_restores_the_selected_project_in_the_full_list() {
    use crate::sidebar::Row;
    let mut a = app(true);
    a.run_act(Act::FocusSidebar);
    a.paste("just");
    let selected = a.preferred_dir();
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(a.side_focus && !a.side_filtering && a.side.filter.is_empty());
    assert_eq!(a.preferred_dir(), selected);
    assert!(matches!(&a.rows()[a.side_sel], Row::Project { name, .. } if name == "justgains"));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!a.side_focus);
}

#[test]
fn keyboard_navigation() {
    let mut a = app(true);
    let _ = draw(&mut a);
    let order = crate::sidebar::live_order(&a.live_infos(), &a.past_infos(), &a.open_infos());
    // alt+3 jumps to live session 3 (sidebar order)
    key(&mut a, KeyCode::Char('3'), KeyModifiers::ALT);
    assert_eq!(a.focused(), Some(order[2]));
    // alt+j / alt+k cycle
    key(&mut a, KeyCode::Char('j'), KeyModifiers::ALT);
    assert_eq!(a.focused(), Some(order[3]));
    key(&mut a, KeyCode::Char('k'), KeyModifiers::ALT);
    assert_eq!(a.focused(), Some(order[2]));
    // alt+a: the blocked session first
    key(&mut a, KeyCode::Char('a'), KeyModifiers::ALT);
    let blocked = a.focused().and_then(|id| a.panes.get(&id)).and_then(|p| p.activity());
    assert_eq!(blocked, Some(Activity::Blocked));
    // alt+J moves to the next project's first session
    let proj = |a: &App| a.focused().and_then(|id| a.panes.get(&id)).and_then(|p| p.as_term_ref()).map(|t| t.meta.project.key.clone());
    let p0 = proj(&a);
    key(&mut a, KeyCode::Char('J'), KeyModifiers::ALT | KeyModifiers::SHIFT);
    assert_ne!(proj(&a), p0);
    // sidebar: alt+b, move, collapse, filter
    key(&mut a, KeyCode::Char('b'), KeyModifiers::ALT);
    assert!(a.side_focus);
    key(&mut a, KeyCode::Home, KeyModifiers::NONE);
    let header = a.side_sel;
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(a.side_sel, header + 1);
    key(&mut a, KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(a.side_sel, header);
    key(&mut a, KeyCode::Char('/'), KeyModifiers::NONE);
    for c in "just".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    let s = draw(&mut a);
    assert!(s.contains("justgains") && !s.contains("dotfiles"), "{s}");
    // rename the selected live session
    key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    a.run_act(Act::Rename);
    assert!(a.renaming.is_some());
    for c in "timer fix".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.live_infos().iter().any(|l| l.name.as_deref() == Some("timer fix")));
    a.run_act(Act::FocusSidebar);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!a.side_focus);
}

/// Draw at w×h and keep the buffer (to look at single cells).
fn draw_buf(app: &mut App, w: u16, h: u16) -> ratatui::buffer::Buffer {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).expect("backend");
    term.draw(|f| app.draw(f)).expect("draw");
    term.backend().buffer().clone()
}

/// The sidebar's right border column, top to bottom.
fn side_edge(a: &App, buf: &ratatui::buffer::Buffer) -> String {
    let x = a.side_area.right() - 1;
    (a.side_area.y..a.side_area.bottom()).map(|y| buf[(x, y)].symbol().to_string()).collect()
}

#[test]
fn sidebar_scrollbar_shows_while_navigating_then_hides() {
    let mut a = app(true);
    a.run_act(Act::FocusSidebar);
    let (w, h) = (120, 22);
    let buf = draw_buf(&mut a, w, h);
    assert!(a.side_thumb.is_empty() && !side_edge(&a, &buf).contains('┃'), "hidden until something moves");
    // keys: down to the end scrolls the list; the thumb sits on the border at the bottom
    key(&mut a, KeyCode::End, KeyModifiers::NONE);
    let buf = draw_buf(&mut a, w, h);
    assert!(a.side_scroll > 0, "the demo list overflows {h} rows");
    let thumb = a.side_thumb;
    assert!(thumb.height >= 1 && thumb.x == a.side_area.right() - 1, "{thumb:?}");
    assert!(side_edge(&a, &buf).contains('┃'));
    // home: back at the top, the thumb moves up
    key(&mut a, KeyCode::Home, KeyModifiers::NONE);
    let _ = draw_buf(&mut a, w, h);
    assert!(a.side_thumb.y < thumb.y, "{:?} vs {thumb:?}", a.side_thumb);
    // a second after the last move it's gone, and the loop doesn't need to wake for it
    a.side_nav_at = Instant::now().checked_sub(Duration::from_secs(2));
    let buf = draw_buf(&mut a, w, h);
    assert!(a.side_thumb.is_empty() && !side_edge(&a, &buf).contains('┃'));
    assert_eq!(side_view::bar_wake(a.side_nav_at), None);
    // the wheel shows it too
    let r = a.side_area;
    a.mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: r.x + 4, row: r.y + 3, modifiers: KeyModifiers::NONE });
    let _ = draw_buf(&mut a, w, h);
    assert!(!a.side_thumb.is_empty());
    assert!(side_view::bar_wake(a.side_nav_at).is_some_and(|d| d <= Duration::from_secs(1)), "the loop wakes to hide it");
}

#[test]
fn sidebar_scrollbar_fades_then_hides() {
    use side_view::bar_alpha;
    assert_eq!(bar_alpha(Duration::ZERO), Some(1.0));
    assert!(bar_alpha(Duration::from_millis(900)).is_some_and(|a| a > 0.0 && a < 1.0));
    assert_eq!(bar_alpha(Duration::from_millis(1100)), None);
}

#[test]
fn sidebar_session_actions_stay_visible_and_clickable_after_scrolling() {
    let mut a = app(true);
    let positions = |a: &App| {
        a.side_hits.iter().filter_map(|(r, hit)| {
            match hit {
                SideHit::Launcher => Some((0, *r)),
                SideHit::Continue => Some((1, *r)),
                _ => None,
            }
        }).collect::<Vec<_>>()
    };
    draw_buf(&mut a, 140, 20);
    let initial = positions(&a);
    assert_eq!(initial.len(), 2);
    a.side_focus = true;
    key(&mut a, KeyCode::End, KeyModifiers::NONE);
    draw_buf(&mut a, 140, 20);
    assert!(a.side_scroll > 0);
    assert_eq!(positions(&a), initial);
    assert!(a.side_thumb.y >= initial[0].1.bottom() && a.side_thumb.bottom() <= initial[1].1.y, "only the project viewport scrolls");
    crate::testkit::snapshot("sidebar-session-actions", 140, 20, |f| a.draw(f));
    let open = initial[0].1;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: open.x + 2, row: open.y, modifiers: KeyModifiers::NONE });
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.tab == crate::launcher::SessionTab::New));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    let history = initial[1].1;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: history.x + 2, row: history.y, modifiers: KeyModifiers::NONE });
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.tab == crate::launcher::SessionTab::Continue));
}

#[test]
fn sidebar_actions_remain_available_while_filtering_and_in_short_windows() {
    let mut a = app(true);
    a.side_focus = true;
    let initial = draw_buf(&mut a, 140, 24);
    let action = |a: &App| a.side_hits.iter().find_map(|(r, hit)| matches!(hit, SideHit::Continue).then_some(*r)).unwrap();
    let position = action(&a);
    key(&mut a, KeyCode::Char('/'), KeyModifiers::NONE);
    for c in "justgains".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    let filtered = draw_buf(&mut a, 140, 24);
    assert_eq!(action(&a), position);
    assert!(matches!(a.rows().get(a.side_sel), Some(crate::sidebar::Row::Project { .. })), "filtering selects the first matching project");
    assert!(crate::testkit::dump(&initial).contains("Continue") && crate::testkit::dump(&filtered).contains("Continue"));
    a.side.filter = "no matching project".into();
    assert!(crate::testkit::dump(&draw_buf(&mut a, 140, 24)).contains("nothing matches"));
    a.side.filter.clear();
    a.side_filtering = false;
    for height in [2, 3, 4, 5, 8, 12, 22] {
        a.side_scroll = 50;
        a.side_manual_scroll = true;
        a.side_nav();
        draw_buf(&mut a, 140, height);
    }
}

#[test]
fn sidebar_wheel_keeps_its_viewport_when_keyboard_focus_stays_in_the_sidebar() {
    let mut a = app(true);
    a.side_focus = true;
    a.side_sel = 0;
    draw_buf(&mut a, 120, 22);
    let row = a.side_hits.iter().find_map(|(r, hit)| matches!(hit, SideHit::Row(0)).then_some(*r)).unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: row.x + 3, row: row.y, modifiers: KeyModifiers::NONE });
    draw_buf(&mut a, 120, 22);
    assert!(a.side_scroll > 0, "wheel scrolling must not snap back to the selected row");
    assert!(a.side_focus, "scrolling must not send subsequent keys to an agent");
    let scrolled = a.side_scroll;
    draw_buf(&mut a, 120, 22);
    assert_eq!(a.side_scroll, scrolled, "the viewport stays where the wheel left it");
    key(&mut a, KeyCode::Home, KeyModifiers::NONE);
    draw_buf(&mut a, 120, 22);
    assert_eq!(a.side_scroll, 0, "keyboard navigation reveals its selection again");
}

#[test]
fn sidebar_wheel_works_over_the_gaps_between_projects() {
    let mut a = app(true);
    draw_buf(&mut a, 120, 22);
    let rows = a.rows();
    let gap = a.side_hits.iter().find_map(|(r, hit)| {
        let SideHit::Row(i) = hit else { return None };
        let pos = ratatui::layout::Position { x: r.x + 3, y: r.y.saturating_sub(1) };
        (matches!(rows.get(*i), Some(crate::sidebar::Row::Project { .. })) && !a.side_hits.iter().any(|(hit, _)| hit.contains(pos))).then_some(pos)
    }).unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: gap.x, row: gap.y, modifiers: KeyModifiers::NONE });
    draw_buf(&mut a, 120, 22);
    assert!(a.side_scroll > 0, "blank space in the sidebar must receive wheel events");
}

#[test]
fn tui_background_output_can_wait_but_focused_output_and_input_paint_now() {
    let mut a = app(true);
    draw(&mut a);
    let focused = a.focused().unwrap();
    let other = *a.panes.keys().find(|id| !a.inner.iter().any(|(shown, _)| shown == *id)).unwrap();
    let now = Instant::now();
    assert!(a.tui_event(Event::Wake(focused.into()), now) <= Instant::now());
    let next = Instant::now();
    assert_eq!(a.tui_event(Event::Wake(other.into()), next), next + OFFSCREEN);
    a.run_act(Act::TileAll);
    draw(&mut a);
    assert!(a.inner.iter().any(|(id, _)| *id == other));
    assert_ne!(a.focused(), Some(other));
    let next = Instant::now();
    assert_eq!(a.tui_event(Event::Wake(other.into()), next), next + AMBIENT);
    let input = Event::Input(crossterm::event::Event::Resize(100, 40));
    assert!(a.tui_event(input, next) <= Instant::now());
}

#[test]
fn tui_terminal_repaints_styles_links_and_themes_on_the_same_text() {
    use ratatui::style::{Color, Modifier};
    let mut a = app(true);
    a.theme = crate::theme::get("paper");
    let id = remote_pane(&mut a, "", Some(0));
    draw(&mut a);
    let area = a.inner.iter().find(|(pane, _)| *pane == id).unwrap().1;
    let pos = (area.x, area.y);
    let linked = |page| format!("\x1b[H\x1b]8;;https://example.org/{page}\x1b\\Read 漢字\x1b]8;;\x1b\\");
    term_of(&mut a, id).feed(linked("one").as_bytes());
    let first = draw_buf(&mut a, W, H);
    let cached = draw_buf(&mut a, W, H);
    assert_eq!(first[pos], cached[pos]);
    assert_eq!(cached[(area.x + 5, area.y)].symbol(), "漢");
    assert!(cached[pos].modifier.contains(Modifier::UNDERLINED));
    assert_eq!(a.panes[&id].link_at(0, 0).as_deref(), Some("https://example.org/one"));
    let mut tiny = ratatui::Terminal::new(ratatui::backend::TestBackend::new(1, 1)).unwrap();
    tiny.draw(|f| {
        a.with_pane(id, |pane, cx| pane.render(f, Rect::default(), cx)).unwrap();
    }).unwrap();
    assert_eq!(a.panes[&id].link_at(0, 0), None);
    draw(&mut a);
    assert_eq!(a.panes[&id].link_at(0, 0).as_deref(), Some("https://example.org/one"));
    term_of(&mut a, id).feed(linked("two").as_bytes());
    draw(&mut a);
    assert_eq!(a.panes[&id].link_at(0, 0).as_deref(), Some("https://example.org/two"));
    term_of(&mut a, id).feed(b"\x1b[H\x1b[1;31mRead\x1b[0m");
    let styled = draw_buf(&mut a, W, H);
    assert!(!styled[pos].modifier.contains(Modifier::UNDERLINED));
    assert!(styled[pos].modifier.contains(Modifier::BOLD));
    assert_eq!(a.panes[&id].link_at(0, 0), None);
    a.theme.ansi = Some([Color::Rgb(5, 100, 80); 16]);
    let themed = draw_buf(&mut a, W, H);
    assert_eq!(themed[pos].fg, Color::Rgb(5, 100, 80));
    term_of(&mut a, id).feed(b"\x1b[H\x1b[2K");
    let blank = draw_buf(&mut a, W, H);
    assert_eq!(blank[pos].symbol(), " ");
    assert!(blank[pos].modifier.is_empty());
    assert_eq!(blank[pos].bg, a.theme.bg);
}

#[test]
fn tui_needs_you_and_dismissal_agree_on_the_sidebar_tab_and_session() {
    use super::project_tabs::StripHit;
    for theme in ["graphite", "paper"] {
        let mut a = app(true);
        a.theme = crate::theme::get(theme);
        let id = session_in(&a, "justgains");
        a.go_session(id);
        a.notes.insert(id, "⏸ Ready to continue?".into());
        let screen = draw_buf(&mut a, W, H);
        let tab = strip_hit(&a, &StripHit::Session(id)).unwrap();
        let panel = a.outer.iter().find(|(pane, _)| *pane == id).unwrap().1;
        let tabs = a.tabs.len();
        assert_eq!(screen[(tab.x, tab.y)].bg, a.theme.warning());
        assert_eq!(screen[(panel.x, panel.y)].fg, a.theme.warning());
        assert!(testkit::dump(&screen).contains("Dismiss all"));
        let x = a.side_hits.iter().find_map(|(r, hit)| matches!(hit, SideHit::Dismiss(p) if *p == id).then_some(*r)).unwrap();
        click_at(&mut a, x, MouseButton::Left);
        let screen = draw_buf(&mut a, W, H);
        assert_eq!(a.tabs.len(), tabs);
        assert!(a.put_away(id));
        assert_ne!(screen[(tab.x, tab.y)].bg, a.theme.warning());
        assert_ne!(screen[(panel.x, panel.y)].fg, a.theme.warning());
        assert!(testkit::dump(&screen).contains("○ waiting"));
    }
}

#[test]
fn sidebar_scroll_and_terminal_paint_do_not_wait_for_the_output_parser() {
    let mut a = app(true);
    a.side_focus = true;
    a.side_sel = 0;
    let before = draw_buf(&mut a, 120, 22);
    let id = a.focused().unwrap();
    let area = a.inner.iter().find(|(pane, _)| *pane == id).unwrap().1;
    let symbols = |buf: &ratatui::buffer::Buffer| {
        (area.y..area.bottom()).flat_map(|y| (area.x..area.right()).map(move |x| buf[(x, y)].symbol().to_string())).collect::<Vec<_>>()
    };
    let parser = a.panes[&id].as_term_ref().unwrap().parser_for_test();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _guard = parser.lock();
        ready_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(2)).is_ok()
    });
    ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let row = a.side_hits.iter().find_map(|(r, hit)| matches!(hit, SideHit::Row(0)).then_some(*r)).unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: row.x + 3, row: row.y, modifiers: KeyModifiers::NONE });
    a.after_events();
    let during = draw_buf(&mut a, 120, 22);
    let _ = release_tx.send(());
    assert!(worker.join().unwrap(), "the UI waited for the terminal parser worker to release its lock");
    assert!(a.side_scroll > 0);
    assert_eq!(symbols(&during), symbols(&before), "keep the last terminal frame while its parser is busy");
}

#[test]
fn sidebar_scrollbar_stays_hidden_when_everything_fits() {
    let mut a = app(true);
    a.run_act(Act::FocusSidebar);
    key(&mut a, KeyCode::End, KeyModifiers::NONE);
    let buf = draw_buf(&mut a, W, 80);
    assert!(a.side_nav_at.is_some() && a.side_scroll == 0);
    assert!(a.side_thumb.is_empty() && !side_edge(&a, &buf).contains('┃'));
}

#[test]
fn prefix_table_and_splits() {
    let mut a = app(true);
    let _ = draw(&mut a);
    let n0 = a.tabs[a.cur].root.leaf_ids().len();
    key(&mut a, KeyCode::Char(' '), KeyModifiers::CONTROL);
    assert!(a.prefix_armed);
    let s = draw(&mut a);
    assert!(s.contains("ctrl+space"), "{s}");
    key(&mut a, KeyCode::Char('z'), KeyModifiers::NONE);
    assert!(a.tabs[a.cur].zoom);
    key(&mut a, KeyCode::Char('z'), KeyModifiers::ALT);
    assert!(!a.tabs[a.cur].zoom);
    // alt+left / right move between the split panes of the first tab
    let f0 = a.focused();
    key(&mut a, KeyCode::Right, KeyModifiers::ALT);
    assert_ne!(a.focused(), f0);
    key(&mut a, KeyCode::Left, KeyModifiers::ALT);
    assert_eq!(a.focused(), f0);
    assert_eq!(a.tabs[a.cur].root.leaf_ids().len(), n0);
}

#[test]
fn session_menu_keyboard_and_mouse_open_the_same_reload_picker() {
    let mut a = app(true);
    let id = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness == Some(bro_core::Harness::Claude))).map(|(id, _)| *id).unwrap();
    a.focus_pane(id);
    key(&mut a, KeyCode::Char(' '), KeyModifiers::CONTROL);
    let screen = draw(&mut a);
    assert!(screen.contains("Reload session with a profile"), "{screen}");
    key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    assert!(a.prefix_armed);
    assert_eq!(a.menu.sel, 1);
    key(&mut a, KeyCode::Char('R'), KeyModifiers::SHIFT);
    assert!(matches!(&a.overlay, Overlay::Resume(p) if matches!(p.from, super::overlays::ResumeFrom::Reload { pane, .. } if pane == id)));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(a.panes.contains_key(&id));
    draw(&mut a);
    let r = a.outer.iter().find(|(pane, _)| *pane == id).unwrap().1;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Right), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
    assert!(a.prefix_armed);
    draw(&mut a);
    let r = a.menu.hits.iter().find(|(_, act)| *act == Act::Reload).unwrap().0;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
    assert!(!a.prefix_armed);
    assert!(matches!(&a.overlay, Overlay::Resume(p) if matches!(p.from, super::overlays::ResumeFrom::Reload { pane, .. } if pane == id)));
    assert!(draw(&mut a).contains("reload with profile"));
}

#[test]
fn session_context_menu_forks_the_clicked_conversation_without_replacing_it() {
    use bro_core::Harness;
    let (mut a, rx) = usage_launch_app();
    let (&id, _) = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness == Some(Harness::Claude))).unwrap();
    a.focus_pane(id);
    let t = a.panes.get_mut(&id).unwrap().as_term().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let source = "11111111-1111-4111-8111-111111111111";
    let path = temp.path().join(format!("{source}.jsonl"));
    std::fs::write(&path, "{}\n").unwrap();
    t.set_insights(crate::panes::insights::Insights::from_transcript(Harness::Claude, &path, Some(source)));
    let sid = t.meta.sid.clone();
    let cwd = t.meta.cwd.clone();
    let store = t.meta.store.clone();
    draw(&mut a);
    let r = a.outer.iter().find(|(pane, _)| *pane == id).unwrap().1;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Right), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
    assert!(draw(&mut a).contains("Fork conversation"));
    let r = a.menu.hits.iter().find(|(_, act)| *act == Act::ForkConversation).unwrap().0;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
    let launch = usage_launch_result(&rx);
    let resume = launch.spec.resume.as_ref().unwrap();
    assert!(resume.fork);
    assert_eq!(resume.session_id, source);
    assert_eq!(launch.spec.cwd, cwd);
    assert_eq!(launch.spec.profile_id, store);
    assert_eq!(launch.place, Place::Tab);
    assert!(launch.into.is_none());
    let count = a.panes.len();
    a.launched(*launch);
    assert_eq!(a.panes.len(), count + 1);
    assert_eq!(a.panes[&id].as_term_ref().unwrap().meta.sid, sid);
    assert_ne!(a.focused(), Some(id));
}

#[test]
fn session_menu_uses_remapped_keys_and_keeps_selection_visible() {
    let mut a = app(true);
    let mut keys = std::collections::BTreeMap::new();
    keys.insert("reload".into(), "prefix v".into());
    a.keymap = crate::keymap::Keymap::new("ctrl+b", &keys);
    assert!(a.keymap.prefix_actions().contains(&("v".into(), Act::Reload)));
    key(&mut a, KeyCode::Char('b'), KeyModifiers::CONTROL);
    key(&mut a, KeyCode::End, KeyModifiers::NONE);
    draw(&mut a);
    assert!(a.menu.top > 0);
    assert_eq!(a.menu.hits.last().unwrap().1, *a.keymap.prefix_actions().last().map(|(_, a)| a).unwrap());
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!a.prefix_armed);
    assert_eq!(a.keymap.after_prefix(&KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT)), Some(Act::Continue));
}

#[test]
fn session_menu_right_click_is_limited_to_the_title_bar() {
    let mut a = app(true);
    draw(&mut a);
    let (id, outer) = a.outer[0];
    let inner = a.inner.iter().find(|(pane, _)| *pane == id).unwrap().1;
    for pos in [
        inner.as_position(),
        Position::new(outer.x, outer.y + 1),
        Position::new(outer.x + 2, outer.bottom() - 1),
        a.side_area.as_position(),
        a.strip.as_position(),
    ] {
        a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Right), column: pos.x, row: pos.y, modifiers: KeyModifiers::NONE });
        assert!(!a.prefix_armed, "right click at {pos:?} must keep the session menu closed");
    }
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Right), column: outer.x + 2, row: outer.y, modifiers: KeyModifiers::NONE });
    assert!(a.prefix_armed);
    assert_eq!(a.focused(), Some(id));
}

#[test]
fn reload_current_profile_keeps_launch_choices_and_replaces_only_its_pane() {
    use bro_core::launch::{LaunchSpec, Permission};
    use bro_core::browser::BrowserMode;
    let (mut a, rx) = usage_launch_app();
    let id = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness == Some(bro_core::Harness::Claude))).map(|(id, _)| *id).unwrap();
    let t = a.panes.get_mut(&id).unwrap().as_term().unwrap();
    let profile = t.meta.store.clone().unwrap();
    let sid = t.meta.sid.clone();
    let spec = LaunchSpec { harness: bro_core::Harness::Claude, profile_id: Some(profile.clone()), provider_id: None, model: Some("claude-opus-4-6".into()), cwd: t.meta.cwd.clone(), resume: None, permission: Permission::Auto, browser: BrowserMode::Chrome, extra_args: vec!["--verbose".into()], orchestrator: false, studio: None };
    t.launch_spec = Some(spec.clone());
    t.meta.name = Some("Keep this name".into());
    t.meta.renamed = true;
    let count = a.panes.len();
    let slots: Vec<_> = a.tabs.iter().map(|tab| tab.root.leaf_ids()).collect();
    a.focus_pane(id);
    a.open_reload(id);
    let Overlay::Resume(p) = &a.overlay else { panic!("profile picker") };
    assert!(p.targets[p.sel].current);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.panes[&id].as_term_ref().unwrap().meta.sid, sid, "keep the session until its replacement is built");
    assert!(a.panes[&id].as_term_ref().unwrap().reloading);
    let mut result = usage_launch_result(&rx);
    assert_eq!(result.into, Some(id));
    assert_eq!(result.spec.profile_id, spec.profile_id);
    assert_eq!(result.spec.model, spec.model);
    assert_eq!(result.spec.permission, spec.permission);
    assert_eq!(result.spec.browser, spec.browser);
    assert_eq!(result.spec.extra_args, spec.extra_args);
    assert_eq!(result.spec.cwd, spec.cwd);
    result.result.as_mut().unwrap().program = "definitely-not-a-program-xyz".into();
    a.launched(*result);
    assert_eq!(a.panes.len(), count);
    assert_eq!(a.tabs.iter().map(|tab| tab.root.leaf_ids()).collect::<Vec<_>>(), slots);
    let t = a.panes[&id].as_term_ref().unwrap();
    assert_ne!(t.meta.sid, sid);
    assert_eq!(t.meta.name.as_deref(), Some("Keep this name"));
    assert!(t.meta.renamed && !t.reloading);
}

#[test]
fn reload_offers_one_profile_and_failed_build_preserves_the_session() {
    let (mut a, rx) = usage_launch_app();
    let id = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness == Some(bro_core::Harness::Codex))).map(|(id, _)| *id).unwrap();
    let profile = a.panes[&id].as_term_ref().unwrap().meta.store.clone().unwrap();
    let sid = a.panes[&id].as_term_ref().unwrap().meta.sid.clone();
    a.svc.update(|st| st.profiles = crate::services::Avail::Ready(st.profiles.ready().unwrap().iter().filter(|p| p.id == profile).cloned().collect()));
    a.open_reload(id);
    let Overlay::Resume(p) = &a.overlay else { panic!("one profile must still be selectable") };
    assert_eq!(p.targets.len(), 1);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let mut result = usage_launch_result(&rx);
    result.result = Err("transcript unavailable".into());
    a.launched(*result);
    assert_eq!(a.panes[&id].as_term_ref().unwrap().meta.sid, sid);
    assert!(!a.panes[&id].as_term_ref().unwrap().reloading);
    a.open_reload(id);
    assert!(matches!(a.overlay, Overlay::Resume(_)), "a failed reload can be retried");
}

#[test]
fn reload_another_profile_uses_its_defaults_and_cancel_keeps_the_session() {
    let (mut a, rx) = usage_launch_app();
    let id = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness == Some(bro_core::Harness::Claude))).map(|(id, _)| *id).unwrap();
    a.open_reload(id);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(a.panes.contains_key(&id));
    assert!(!a.panes[&id].as_term_ref().unwrap().reloading);
    a.open_reload(id);
    let Overlay::Resume(p) = &mut a.overlay else { panic!("profile picker") };
    p.sel = p.targets.iter().position(|t| !t.current).unwrap();
    let target = p.targets[p.sel].profile_id.clone();
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let result = usage_launch_result(&rx);
    assert_eq!(result.into, Some(id));
    assert_eq!(result.spec.profile_id.as_deref(), Some(target.as_str()));
    assert!(result.spec.provider_id.is_none() && result.spec.model.is_none());
    a.open_reload(id);
    assert!(matches!(a.overlay, Overlay::None), "only one reload can build at a time");
}

#[test]
fn mouse_clicks_sidebar_rows_and_drags_dividers() {
    let mut a = app(true);
    let _ = draw(&mut a);
    // click the row of the blocked (justgains) session
    let rows = a.rows();
    let i = rows.iter().position(|r| matches!(r, crate::sidebar::Row::Live { info, .. } if info.activity == Some(Activity::Blocked))).unwrap();
    let (r, _) = a.side_hits.iter().find(|(_, h)| matches!(h, SideHit::Row(x) if *x == i)).cloned().unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 4, row: r.y, modifiers: KeyModifiers::NONE });
    assert_eq!(a.focused().and_then(|id| a.panes.get(&id)).and_then(|p| p.activity()), Some(Activity::Blocked));
    // back to the split tab; drag its divider
    a.cur = 0;
    let _ = draw(&mut a);
    let before = a.tabs[0].root.ratio_at(&[]).unwrap();
    let mid = a.outer[0].1.right();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: mid - 1, row: a.outer[0].1.y + 5, modifiers: KeyModifiers::NONE });
    a.mouse(MouseEvent { kind: MouseEventKind::Drag(MouseButton::Left), column: mid + 10, row: a.outer[0].1.y + 5, modifiers: KeyModifiers::NONE });
    a.mouse(MouseEvent { kind: MouseEventKind::Up(MouseButton::Left), column: mid + 10, row: a.outer[0].1.y + 5, modifiers: KeyModifiers::NONE });
    assert!(a.tabs[0].root.ratio_at(&[]).unwrap() > before);
}

#[test]
fn selection_copies_from_the_rendered_buffer() {
    let mut a = app(true);
    let _ = draw(&mut a);
    let (_, inner) = a.inner[0];
    let ev = |kind, x, y| MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE };
    a.mouse(ev(MouseEventKind::Down(MouseButton::Left), inner.x, inner.y + 1));
    a.mouse(ev(MouseEventKind::Drag(MouseButton::Left), inner.x + 10, inner.y + 1));
    a.mouse(ev(MouseEventKind::Up(MouseButton::Left), inner.x + 10, inner.y + 1));
    let _ = draw(&mut a);
    assert!(a.toasts.latest().is_some_and(|t| t.text.starts_with("copied")), "{:?}", a.toasts.latest());
}

#[test]
fn bridge_create_targets() {
    use super::sessions::create_target;
    use bro_core::Harness;
    assert_eq!(create_target(Some("shell")), None);
    assert_eq!(create_target(None), None);
    assert_eq!(create_target(Some("pi")), Some((Harness::Pi, None)));
    assert_eq!(create_target(Some("claude")), Some((Harness::Claude, None)));
    assert_eq!(create_target(Some("codex:team")), Some((Harness::Codex, Some("codex:team".into()))));
    assert_eq!(create_target(Some("claude:work")), Some((Harness::Claude, Some("claude:work".into()))));
    assert_eq!(create_target(Some("weird")), None);
}

#[test]
fn bridge_commands_drive_sessions() {
    let mut a = app(true);
    let _ = draw(&mut a);
    let sid = |a: &App, id: PaneId| a.panes.get(&id).and_then(|p| p.as_term_ref()).map(|t| t.meta.sid.clone()).unwrap();
    let order = crate::sidebar::live_order(&a.live_infos(), &a.past_infos(), &a.open_infos());
    let target = order[3];
    a.bridge_command(bro_bridge::BridgeCommand::Rename { id: sid(&a, target), title: "from phone".into() });
    assert!(a.live_infos().iter().any(|l| l.name.as_deref() == Some("from phone")));
    a.bridge_command(bro_bridge::BridgeCommand::Focus { id: sid(&a, target) });
    assert_eq!(a.focused(), Some(target));
    let n = a.panes.len();
    a.bridge_command(bro_bridge::BridgeCommand::Kill { id: sid(&a, target) });
    assert_eq!(a.panes.len(), n - 1);
}

#[test]
fn browser_handoff_dismissal_is_local_to_the_request_and_survives_refresh() {
    use super::browser_handoff::HandoffAction;
    let mut a = app(true);
    let pane = a.focused().unwrap();
    let owner = a.panes[&pane].as_term_ref().unwrap().meta.sid.clone();
    let request = bro_bridge::BrowserHandoff {
        id: "first".into(), tab_id: 42, title: "Channel content".into(), reason: "Optional step".into(),
        phase: "requested".into(), session: Some(owner), viewer_available: true, returning: false,
    };
    let other = bro_bridge::BrowserHandoff { tab_id: 43, id: "second".into(), session: None, ..request.clone() };
    let pending = vec![request.clone(), other.clone()];
    a.set_browser_handoffs(pending.clone());
    let s = draw(&mut a);
    assert!(s.contains("Browser needs your input") && s.contains("Channel content · Optional step") && s.contains("Return control"), "{s}");
    assert_eq!(a.browser_handoffs.hits.len(), 4);
    let hit = |a: &App, action: HandoffAction| a.browser_handoffs.hits.iter().find(|(_, hit)| *hit == action).unwrap().0;
    let next = hit(&a, HandoffAction::Next);
    click_at(&mut a, next, MouseButton::Left);
    draw(&mut a);
    let dismiss = HandoffAction::Dismiss(43, "second".into());
    let close = hit(&a, dismiss.clone());
    click_at(&mut a, close, MouseButton::Left);
    a.set_browser_handoffs(pending);
    assert_eq!(a.browser_handoffs.visible, [request.clone()]);
    assert!(a.panes[&pane].as_term_ref().unwrap().browser_waiting().is_some());
    a.run_act(Act::Dismiss);
    a.set_browser_handoffs(vec![request.clone(), other]);
    assert!(a.panes[&pane].as_term_ref().unwrap().browser_handoff.is_none());
    assert!(!draw(&mut a).contains("Browser needs your input"));
    assert!(a.browser_handoffs.hits.is_empty());
    let fresh = bro_bridge::BrowserHandoff { id: "new".into(), ..request.clone() };
    a.set_browser_handoffs(vec![fresh.clone()]);
    a.browser_action(HandoffAction::Dismiss(42, request.id));
    assert_eq!(a.browser_handoffs.visible, [fresh]);
    assert_eq!(a.panes[&pane].as_term_ref().unwrap().browser_waiting().unwrap().id, "new");
    a.set_browser_handoffs(vec![]);
    assert!(a.panes[&pane].as_term_ref().unwrap().browser_handoff.is_none());
}

#[test]
fn browser_handoff_controls_fit_and_cannot_interrupt_a_viewer() {
    use super::browser_handoff::HandoffAction;
    let mut a = app(false);
    a.sidebar = false;
    for (phase, returning) in [("requested", false), ("requested", true), ("human", false), ("connecting", false)] {
        a.set_browser_handoffs(vec![bro_bridge::BrowserHandoff {
            id: "h".into(), tab_id: 1, title: "A very long title\nwith line breaks".into(), reason: "漢字".repeat(80),
            phase: phase.into(), viewer_available: false, returning, session: None,
        }]);
        for (width, height) in [(20, 6), (24, 10), (35, 12), (90, 24)] {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            term.draw(|f| a.draw(f)).unwrap();
            let hits = &a.browser_handoffs.hits;
            if height < 9 { assert!(hits.is_empty()); continue; }
            assert!(matches!(&hits[0].1, HandoffAction::Dismiss(1, id) if id == "h"));
            assert_eq!(hits.len(), if phase == "requested" && !returning { 3 } else { 1 });
            assert!(hits.iter().all(|(rect, _)| rect.right() <= width && rect.bottom() <= a.body.y));
        }
    }
}

#[test]
fn browser_handoff_resumes_only_its_idle_owner_and_deduplicates_delivery() {
    fn answer(receiver: &mut tokio::sync::oneshot::Receiver<Result<bool, String>>) -> Result<bool, String> {
        for _ in 0..100 {
            if let Ok(value) = receiver.try_recv() { return value; }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("browser wake did not confirm its delivery");
    }
    let mut a = app(true);
    let pane = a.panes.iter().find(|(_, pane)| pane.as_term_ref().is_some()).map(|(id, _)| *id).unwrap();
    let term = a.panes.get_mut(&pane).and_then(|pane| pane.as_term()).unwrap();
    let sid = term.meta.sid.clone();
    term.meta.harness = Some(bro_core::Harness::Codex);
    term.feed("\x1b[2J\x1b[H› ".as_bytes());
    term.set_screen_status(Some(Activity::Working));
    let send = |a: &mut App, event: &str| {
        let (reply, answer) = tokio::sync::oneshot::channel();
        a.bridge_command(bro_bridge::BridgeCommand::BrowserResume {
            id: sid.clone(), event_id: event.into(), text: "[browser handoff wake] Recheck tab 42.".into(), reply,
        });
        answer
    };
    let mut blocked = send(&mut a, "wake");
    assert_eq!(answer(&mut blocked), Ok(false));
    a.panes.get_mut(&pane).and_then(|pane| pane.as_term()).unwrap().set_screen_status(Some(Activity::Idle));
    a.focus.draft(pane).area.set_text("Keep my draft");
    let mut drafted = send(&mut a, "wake");
    assert_eq!(answer(&mut drafted), Ok(false));
    assert_eq!(a.focus.draft(pane).area.text(), "Keep my draft");
    a.focus.draft(pane).area.set_text("");
    let mut delivered = send(&mut a, "wake");
    a.panes.get_mut(&pane).and_then(|pane| pane.as_term()).unwrap().flush_outbox();
    assert_eq!(answer(&mut delivered), Ok(true));
    let bytes = a.panes.get(&pane).and_then(|pane| pane.as_term_ref()).unwrap().sent.clone();
    assert!(String::from_utf8_lossy(&bytes).contains("Recheck tab 42"));
    assert!(bytes.ends_with(b"\r"));
    let mut duplicate = send(&mut a, "wake");
    assert_eq!(answer(&mut duplicate), Ok(true));
    assert_eq!(a.panes.get(&pane).and_then(|pane| pane.as_term_ref()).unwrap().sent, bytes);
    let (reply, mut missing) = tokio::sync::oneshot::channel();
    a.bridge_command(bro_bridge::BridgeCommand::BrowserResume { id: "not-the-owner".into(), event_id: "another".into(), text: "Do not deliver".into(), reply });
    assert!(answer(&mut missing).unwrap_err().contains("not open"));
}

#[test]
fn bridge_composed_input_reports_the_session_write_result() {
    let mut a = app(true);
    let _ = draw(&mut a);
    let pane = a.panes.iter().find(|(_, pane)| pane.as_term_ref().is_some()).map(|(id, _)| *id).unwrap();
    let term = a.panes.get_mut(&pane).and_then(|pane| pane.as_term()).unwrap();
    let sid = term.meta.sid.clone();
    term.set_test_writer(Box::new(std::io::sink()));
    let (reply, mut answer) = tokio::sync::oneshot::channel();
    a.bridge_command(bro_bridge::BridgeCommand::Write { id: sid.clone(), data: b"hello".to_vec(), reply });
    assert!(answer.try_recv().unwrap().is_ok());
    assert!(a.panes.get(&pane).and_then(|pane| pane.as_term_ref()).unwrap().sent.ends_with(b"hello"));

    struct Closed;
    impl std::io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> { Err(std::io::ErrorKind::BrokenPipe.into()) }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    a.panes.get_mut(&pane).and_then(|pane| pane.as_term()).unwrap().set_test_writer(Box::new(Closed));
    let (reply, mut answer) = tokio::sync::oneshot::channel();
    a.bridge_command(bro_bridge::BridgeCommand::Write { id: sid, data: b"hello".to_vec(), reply });
    assert!(answer.try_recv().unwrap().unwrap_err().contains("could not receive"));
    let (reply, mut answer) = tokio::sync::oneshot::channel();
    a.bridge_command(bro_bridge::BridgeCommand::Write { id: "closed-session".into(), data: b"hello".to_vec(), reply });
    assert!(answer.try_recv().unwrap().unwrap_err().contains("no longer available"));
}

#[test]
fn the_claude_mod_hears_how_long_ago_you_typed_into_a_session() {
    let mut a = app(true);
    let _ = draw(&mut a);
    let pane = a.panes.iter().find(|(_, pane)| pane.as_term_ref().is_some()).map(|(id, _)| *id).unwrap();
    let term = a.panes.get_mut(&pane).and_then(|pane| pane.as_term()).unwrap();
    let sid = term.meta.sid.clone();
    term.set_test_writer(Box::new(std::io::sink()));
    let typed_ago = |a: &mut App, id: &str| {
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        a.bridge_command(bro_bridge::BridgeCommand::TypedAgo { id: id.into(), timer: None, reply });
        answer.try_recv().unwrap()
    };
    let before = typed_ago(&mut a, &sid).unwrap();

    // it says what its question's clock reads as it asks: bro counts along, even with that line off the screen
    let timer = bro_bridge::QuestionTimer { total: 30, closes_at: None, paused_at: Some(19) };
    let (reply, _answer) = tokio::sync::oneshot::channel();
    a.bridge_command(bro_bridge::BridgeCommand::TypedAgo { id: sid.clone(), timer: Some(timer), reply });
    assert_eq!(a.panes[&pane].as_term_ref().unwrap().question_timer(), Some(timer));
    let _ = typed_ago(&mut a, &sid);
    assert_eq!(a.panes[&pane].as_term_ref().unwrap().question_timer(), None, "a mod that says nothing of a clock has none");

    // a key (here the phone's): the question timer hears it at once
    a.bridge_command(bro_bridge::BridgeCommand::Input { id: sid.clone(), data: b"2".to_vec() });
    let ago = typed_ago(&mut a, &sid).unwrap().expect("typed");
    assert!(ago < std::time::Duration::from_secs(5), "{ago:?}");
    assert!(before.is_none_or(|b| ago <= b + std::time::Duration::from_secs(5)));
    assert!(typed_ago(&mut a, "closed-session").unwrap_err().contains("no such session"));
}

#[test]
fn launched_sessions_open_panes_and_report_errors() {
    let mut a = app(false);
    let spec = bro_core::launch::LaunchSpec {
        harness: bro_core::Harness::Codex,
        profile_id: Some("codex:local".into()),
        provider_id: None,
        model: Some("gpt-5.2".into()),
        cwd: std::env::temp_dir(),
        resume: None,
        permission: bro_core::launch::Permission::Default,
        browser: bro_core::browser::BrowserMode::Off,
        extra_args: vec![],
        orchestrator: false,
        studio: None,
    };
    let bad = crate::services::Launched { spec: spec.clone(), place: Place::Tab, reply: None, trust_folder: false, name: None, remember: false, result: Err("no key".into()), route_id: None, note: None, into: None };
    a.launched(bad);
    assert!(a.tabs.is_empty());
    assert!(a.toasts.latest().unwrap().text.contains("no key"));
    let cmd = bro_core::launch::CommandSpec { program: "definitely-not-a-program-xyz".into(), label: "codex · local · gpt-5.2".into(), cwd: std::env::temp_dir(), ..Default::default() };
    let ok = crate::services::Launched { spec, place: Place::Tab, reply: None, trust_folder: false, name: None, remember: true, result: Ok(cmd), route_id: None, note: None, into: None };
    a.launched(ok);
    assert_eq!(a.tabs.len(), 1);
    assert_eq!(a.recents.len(), 1);
    // spawning a missing program shows the error in the pane instead of crashing
    let s = draw(&mut a);
    assert!(s.contains("local · gpt-5.2"), "{s}");
    assert!(s.contains("couldn't start") || s.contains("definitely-not"), "{s}");
}

#[test]
fn usage_block_collapses_to_claude_and_codex_totals() {
    let mut a = app(true);
    assert!(!a.usage_expanded);
    let s = shot(&mut a, "usage-collapsed");
    let foot: Vec<&str> = s.lines().skip_while(|l| !l.contains("usage left")).take(4).collect();
    let foot = foot.join("\n");
    assert!(foot.contains("claude") && foot.contains("codex"), "totals\n{s}");
    assert!(!foot.contains("personal"), "no per-profile rows when collapsed\n{s}");
    a.usage_expanded = true; // (toggle_usage_details also saves; tests don't touch settings)
    let s = shot(&mut a, "usage-expanded");
    assert!(s.contains("personal") && s.contains("team"), "every profile\n{s}");
}

#[test]
fn earlier_sessions_live_in_the_continue_tab_not_the_sidebar() {
    let mut a = app(true);
    let s = draw(&mut a);
    assert!(s.contains("Continue") && !s.contains("port the oriel event loop"), "{s}");
    // alt+r opens the shared dialog on Continue, scoped to the current project
    key(&mut a, KeyCode::Char('r'), KeyModifiers::ALT);
    let count = |a: &App| match &a.overlay {
        Overlay::Launcher(l) => l.continue_picker.view().len(),
        _ => panic!("session dialog"),
    };
    let before = count(&a);
    assert!(before > 0);
    let s = shot(&mut a, "continue-picker");
    assert!(s.contains("Continue") && s.contains("All sessions"), "{s}");
    // del archives, ctrl+z brings it back
    key(&mut a, KeyCode::Delete, KeyModifiers::NONE);
    assert_eq!(count(&a), before - 1);
    key(&mut a, KeyCode::Char('z'), KeyModifiers::CONTROL);
    assert_eq!(count(&a), before);
    // Tab: every project
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    assert!(count(&a) >= before);
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.continue_picker.all));
    draw(&mut a);
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
    let scoped = l.hits.iter().find_map(|(r, hit)| matches!(hit, crate::launcher::Hit::ContinueScope(false)).then_some(*r)).unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: scoped.x + 1, row: scoped.y, modifiers: KeyModifiers::NONE });
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if !l.continue_picker.all && l.continue_picker.view().len() == before));
    // New Session remains reachable from the same window.
    draw(&mut a);
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
    let new_tab = l.hits.iter().find_map(|(r, hit)| (*hit == crate::launcher::Hit::Tab(crate::launcher::SessionTab::New)).then_some(*r)).unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: new_tab.x + 2, row: new_tab.y, modifiers: KeyModifiers::NONE });
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.tab == crate::launcher::SessionTab::New));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::None));
}

#[test]
fn all_sessions_resumes_in_the_selected_sessions_project() {
    use super::overlays::ResumeFrom;
    let (mut a, rx) = usage_launch_app();
    a.open_continue();
    let Overlay::Launcher(l) = &mut a.overlay else { panic!("session dialog") };
    let selected_project = l.continue_picker.project.as_ref().unwrap().0.clone();
    assert!(!l.continue_picker.all);
    assert!(l.continue_picker.view().iter().all(|e| e.project_key == selected_project));
    l.continue_picker.set_all(true);
    let foreign = l.continue_picker.view().iter().position(|e| e.project_key != selected_project && e.harness == bro_core::Harness::Claude).expect("another project's Claude session");
    l.continue_picker.sel = foreign;
    let entry = l.continue_picker.view()[foreign].clone();
    let past = a.svc.state().past.ready().and_then(|sessions| sessions.get(entry.idx).cloned()).unwrap();
    let expected_dir = past.cwd.clone().or_else(|| past.project.as_ref().map(|p| p.root.clone())).unwrap();
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let Overlay::Resume(p) = &mut a.overlay else { panic!("login picker") };
    assert!(matches!(&p.from, ResumeFrom::Past(s) if s.id == entry.id));
    p.sel = p.targets.iter().position(|t| t.current).expect("original login");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let launch = usage_launch_result(&rx);
    assert_eq!(launch.spec.resume.as_ref().unwrap().session_id, entry.id);
    assert_eq!(launch.spec.cwd, expected_dir);
    assert_eq!(a.svc.project_for(&launch.spec.cwd).key, entry.project_key);
}

#[test]
fn picking_several_sessions_opens_loaders_and_starts_them_one_at_a_time() {
    let (mut a, rx) = usage_launch_app();
    a.open_continue();
    let Overlay::Launcher(l) = &mut a.overlay else { panic!("session dialog") };
    l.continue_picker.set_all(true);
    let picked: Vec<String> = l.continue_picker.view().iter().take(3).map(|e| e.id.clone()).collect();
    assert_eq!(picked.len(), 3, "the demo has earlier sessions");
    let before = a.panes.len();
    key(&mut a, KeyCode::Down, KeyModifiers::SHIFT);
    key(&mut a, KeyCode::Down, KeyModifiers::SHIFT);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::None), "no login picker for several");
    assert_eq!(a.panes.len(), before + 3, "a placeholder per session, right away");
    let ids = a.stack.clone();
    assert_eq!(ids.len(), 3, "shown side by side");
    let queued = |a: &App, id: PaneId| a.panes.get(&id).and_then(|p| p.as_term_ref()).and_then(|t| t.queued);
    assert!(ids.iter().all(|id| queued(&a, *id).is_some()));
    assert!(queued(&a, ids[0]).unwrap().starting);
    assert_eq!(queued(&a, ids[2]).unwrap().ahead, 2);
    let s = draw(&mut a);
    assert!(s.contains("Resuming") && s.contains("in line"), "{s}");

    // only the first one launches; it takes over its placeholder's pane
    let mut first = usage_launch_result(&rx);
    assert_eq!(first.into, Some(ids[0]));
    assert_eq!(first.spec.resume.as_ref().unwrap().session_id, picked[0]);
    if let Ok(cmd) = &mut first.result {
        cmd.program = "definitely-not-a-program-xyz".into();
    }
    a.launched(*first);
    assert!(queued(&a, ids[0]).is_none());
    assert_eq!(a.panes.len(), before + 3);
    assert!(a.resume_queue.starting.is_none() && a.resume_queue.next_at.is_some(), "waits before the next");
    a.pump_resumes();
    assert_eq!(a.resume_queue.waiting.len(), 2, "still in its gap");

    // a placeholder you close drops out of the line
    a.close(ids[2]);
    a.resume_queue.next_at = Some(Instant::now());
    a.pump_resumes();
    assert!(a.resume_queue.waiting.is_empty());
    assert_eq!(usage_launch_result(&rx).into, Some(ids[1]));
}

#[test]
fn resuming_offers_every_login_of_that_kind() {
    use crate::sidebar::Row;
    use super::overlays::{ResumeFrom, ResumePicker};
    let mut a = app(true);
    // an earlier claude session from the continue picker: Enter asks which login, current one first
    key(&mut a, KeyCode::Char('r'), KeyModifiers::ALT);
    let Overlay::Launcher(l) = &mut a.overlay else { panic!("session dialog") };
    let c = &mut l.continue_picker;
    c.set_all(true);
    let pos = c.view().iter().position(|e| e.harness == bro_core::Harness::Claude && e.login.is_some()).unwrap();
    c.sel = pos;
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let Overlay::Resume(p) = &a.overlay else { panic!("resume picker") };
    let p: &ResumePicker = p;
    assert!(matches!(p.from, ResumeFrom::Past(_)));
    assert!(p.targets[0].current);
    assert!(p.targets.len() >= 3 && p.targets.iter().all(|t| t.profile_id.starts_with("claude:")));
    let s = shot(&mut a, "resume-picker");
    assert!(s.contains("resume in") && s.contains("current") && s.contains("% left"), "{s}");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    a.run_act(Act::FocusSidebar);
    // a running claude session: the switch-login action moves it to another login
    let live = a.rows().iter().position(|r| matches!(r, Row::Live { info, .. } if info.harness == Some(bro_core::Harness::Claude))).unwrap();
    a.side_sel = live;
    let Row::Live { info, .. } = a.rows()[live].clone() else { panic!("live session") };
    a.focus_pane(info.pane);
    a.run_act(Act::SwitchLogin);
    let Overlay::Resume(p) = &a.overlay else { panic!("switch picker") };
    assert!(matches!(p.from, ResumeFrom::Live { .. }));
    assert!(!p.targets[p.sel].current, "starts on another login");
}

#[test]
fn nearly_empty_login_preselects_the_roomiest_other() {
    use super::overlays::ResumeTarget;
    let t = |id: &str, left: f64, current: bool| ResumeTarget { profile_id: id.into(), name: id.into(), detail: String::new(), left: Some(left), current };
    assert_eq!(App::resume_default(&[t("a", 50.0, true), t("b", 90.0, false)]), 0, "enough left: stay");
    assert_eq!(App::resume_default(&[t("a", 4.0, true), t("b", 90.0, false), t("c", 30.0, false)]), 1);
}

#[test]
fn projects_are_opened_explicitly_and_new_sessions_start_in_the_current_one() {
    use crate::sidebar::Row;
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("fresh");
    std::fs::create_dir_all(&project).unwrap();
    // The path bar opens the folder picker; a typed path opens that folder.
    a.run_act(Act::FocusSidebar);
    key(&mut a, KeyCode::Char('n'), KeyModifiers::ALT);
    key(&mut a, KeyCode::Char('p'), KeyModifiers::ALT);
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.project_picker.is_some()));
    a.paste(&project.to_string_lossy());
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.open_projects.contains(&a.svc.project_for(&project).root));
    assert!(a.rows().iter().any(|r| matches!(r, Row::Project { name, .. } if name == "fresh")));
    // Opening the project immediately offers a session in its directory.
    let Overlay::Launcher(l) = &a.overlay else { panic!("launcher") };
    assert_eq!(l.dir, a.svc.project_for(&project).root);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    // Delete on the project takes it off the list
    a.side_focus = true;
    a.side_sel = a.rows().iter().position(|r| matches!(r, Row::Project { name, .. } if name == "fresh")).unwrap();
    key(&mut a, KeyCode::Delete, KeyModifiers::NONE);
    assert!(!a.rows().iter().any(|r| matches!(r, Row::Project { name, .. } if name == "fresh")));
}

#[test]
fn clicking_a_project_in_the_path_bar_updates_the_session_dialog() {
    let mut a = app(true);
    let project = tempfile::tempdir().unwrap();
    let root = a.svc.project_for(project.path()).root;
    let panes = a.panes.len();
    open_project_picker(&mut a);
    a.paste(&project.path().to_string_lossy());
    draw(&mut a);
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
    let p = l.project_picker.as_ref().expect("project picker");
    let r = p.hits.iter().find(|(_, i)| *i == p.sel).unwrap().0;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE });
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
    assert_eq!(l.dir, root);
    assert_eq!(l.place, Place::Tab);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::None));
    assert!(a.open_projects.contains(&root));
    assert_eq!(a.panes.len(), panes, "cancel does not start a session");
    assert_eq!(a.preferred_dir(), Some(root));
}

#[test]
fn session_dialog_switches_to_an_open_project_without_resetting_the_agent() {
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    a.open_projects.roots.clear();
    a.open_projects.add(first.clone());
    a.open_projects.add(second.clone());
    a.pick_project(first.clone());
    a.open_launcher(Some(first.clone()), Place::Tab);
    let rendered = draw(&mut a);
    assert!(rendered.contains("change alt+p") && rendered.contains("first"), "the session dialog shows the selected project as a chip\n{rendered}");
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
    let row = l.hits.iter().find_map(|(r, hit)| (*hit == crate::launcher::Hit::Project).then_some(*r)).unwrap();
    let tabs = l.hits.iter().find_map(|(r, hit)| matches!(hit, crate::launcher::Hit::Harness(_)).then_some(*r)).unwrap();
    assert!(row.bottom() < tabs.y, "the project path sits above the agent tabs");
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: row.x + 2, row: row.y, modifiers: KeyModifiers::NONE });
    let chooser = draw(&mut a);
    assert!(chooser.contains("choose project") && chooser.contains("current"));
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
    let picker = l.project_picker.as_ref().unwrap();
    let second_row = picker.hits.iter().find_map(|(r, i)| (picker.view()[*i].0 == second).then_some(*r)).unwrap();
    let harness = l.harness;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: second_row.x + 2, row: second_row.y, modifiers: KeyModifiers::NONE });
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog stays open") };
    assert_eq!(l.dir, second);
    assert_eq!(l.harness, harness);
    assert_eq!(l.spec().unwrap().cwd, second);
    let second_key = a.svc.project_for(&second).key;
    assert_eq!(l.continue_picker.project.as_ref().unwrap().0, second_key);
    assert!(!l.continue_picker.all && l.continue_picker.view().is_empty());
    assert_eq!(a.preferred_dir(), Some(second));
    key(&mut a, KeyCode::Char('r'), KeyModifiers::ALT);
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.continue_picker.all && !l.continue_picker.view().is_empty()));
    let compact = crate::testkit::dump(&draw_buf(&mut a, 66, 16));
    assert!(compact.contains("second") && compact.contains("change"), "the project path stays visible in a short window\n{compact}");
    a.select_launcher_project(first);
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.continue_picker.all), "all sessions stays global when the path bar changes");
}

#[test]
fn session_dialog_path_opens_a_new_project_after_creation() {
    let (mut a, rx) = folder_creation_app();
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let new_project = root.path().join("new project");
    std::fs::create_dir(&first).unwrap();
    a.open_projects.add(first.clone());
    a.pick_project(first.clone());
    a.open_launcher(Some(first.clone()), Place::Tab);
    key(&mut a, KeyCode::Char('p'), KeyModifiers::ALT);
    a.paste(&new_project.to_string_lossy());
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.project_picker.as_ref().is_some_and(|p| p.pending.is_some())));
    assert!(!new_project.exists());
    finish_folder_creation(&mut a, &rx);
    assert!(new_project.is_dir());
    assert!(a.open_projects.contains(&new_project));
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog stays open") };
    assert!(l.project_picker.is_none());
    assert_eq!(l.spec().unwrap().cwd, new_project);
    assert_eq!(a.preferred_dir(), Some(new_project));
}

fn folder_creation_app() -> (App, std::sync::mpsc::Receiver<Event>) {
    testkit::isolate();
    let (tx, rx) = std::sync::mpsc::channel();
    let svc = Services::offline(fallback_settings(), tx.clone());
    (App::new(svc, tx, Opts { demo: false, fixed_demo: true, load_recents: false }), rx)
}

fn finish_folder_creation(a: &mut App, rx: &std::sync::mpsc::Receiver<Event>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let event = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("folder creation finished");
        let finished = matches!(event, Event::FolderCreated(_, _));
        a.handle(event);
        if finished { break; }
    }
}

fn open_project_picker(a: &mut App) {
    a.open_launcher(None, Place::Tab);
    key(a, KeyCode::Char('p'), KeyModifiers::ALT);
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.project_picker.is_some()));
}

fn choose_folder(a: &mut App, mouse: bool) {
    if mouse {
        draw(a);
        let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
        let p = l.project_picker.as_ref().expect("project picker");
        let r = p.hits.iter().find(|(_, i)| *i == p.sel).unwrap().0;
        a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE });
    } else {
        key(a, KeyCode::Enter, KeyModifiers::NONE);
    }
}

#[test]
fn creating_a_project_folder_uses_it_for_the_session_and_launch_command() {
    for mouse in [false, true] {
        for in_repo in [false, true] {
            let (mut a, rx) = folder_creation_app();
            let projects = a.open_projects.roots.clone();
            let dir = tempfile::tempdir().unwrap();
            if in_repo {
                std::fs::create_dir(dir.path().join(".git")).unwrap();
            }
            let project = dir.path().join("new parent").join("project with spaces 日本語");
            open_project_picker(&mut a);
            let suffix = if mouse { std::path::MAIN_SEPARATOR.to_string() } else { String::new() };
            a.paste(&format!("\"{}{suffix}\"", project.display()));
            assert!(draw(&mut a).contains("create and use"));
            assert!(!project.exists(), "typing a path does not create it");
            choose_folder(&mut a, mouse);
            assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.project_picker.as_ref().is_some_and(|p| p.pending.is_some())));
            assert_eq!(a.open_projects.roots, projects, "creation must finish before the project is added");
            finish_folder_creation(&mut a, &rx);
            assert!(project.is_dir(), "missing parents and the selected folder are created");
            let root = a.svc.project_for(&project).root;
            assert!(a.open_projects.contains(&root));
            if in_repo { assert_eq!(root, dir.path()); }
            let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
            assert_eq!(l.dir, project, "a git ancestor must not replace the selected working directory");
            assert_eq!(l.spec().unwrap().cwd, project);
            key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
            let launch = usage_launch_result(&rx);
            assert_eq!(launch.spec.cwd, project);
            assert_eq!(launch.result.unwrap().cwd, project, "the command sent to the PTY uses the created directory");
        }
    }
}

#[test]
fn folder_creation_errors_keep_the_modal_open_and_allow_a_corrected_path() {
    for mouse in [false, true] {
        for blocked_parent in [false, true] {
            let (mut a, rx) = folder_creation_app();
            let projects = a.open_projects.roots.clone();
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("existing file");
            std::fs::write(&file, "keep this content").unwrap();
            let blocked = if blocked_parent { file.join("child") } else { file.clone() };
            open_project_picker(&mut a);
            a.paste(&blocked.to_string_lossy());
            choose_folder(&mut a, mouse);
            if matches!(a.overlay, Overlay::Launcher(ref l) if l.project_picker.as_ref().is_some_and(|p| p.pending.is_some())) {
                finish_folder_creation(&mut a, &rx);
            }
            let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
            let p = l.project_picker.as_ref().expect("a failed folder stays in the picker");
            assert_eq!(p.filter, blocked.to_string_lossy());
            assert!(p.pending.is_none() && p.error.is_some());
            let error = p.error.as_ref().unwrap().clone();
            assert!(draw(&mut a).contains(&error.chars().take(35).collect::<String>()), "the error is visible in the modal");
            assert_eq!(a.open_projects.roots, projects);
            assert!(a.cur_project.is_none());
            assert!(a.panes.is_empty());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep this content");
            key(&mut a, KeyCode::Char('u'), KeyModifiers::CONTROL);
            let valid = dir.path().join("corrected project");
            a.paste(&valid.to_string_lossy());
            choose_folder(&mut a, mouse);
            finish_folder_creation(&mut a, &rx);
            assert!(valid.is_dir());
            assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.dir == valid));
        }
    }
}

#[test]
fn cancelling_folder_creation_ignores_its_completion_in_a_new_modal() {
    let (mut a, rx) = folder_creation_app();
    let projects = a.open_projects.roots.clone();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("cancelled project");
    open_project_picker(&mut a);
    a.paste(&project.to_string_lossy());
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
    let p = l.project_picker.as_ref().expect("creating folder");
    let request = p.pending.unwrap();
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    a.paste("ignored while creating");
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.project_picker.as_ref().is_some_and(|p| p.pending == Some(request) && p.filter == project.to_string_lossy())));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    open_project_picker(&mut a);
    finish_folder_creation(&mut a, &rx);
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.project_picker.as_ref().is_some_and(|p| p.pending.is_none() && p.error.is_none() && p.filter.is_empty())));
    assert_eq!(a.open_projects.roots, projects, "a dismissed request cannot open a project later");
    assert!(rx.try_iter().all(|event| !matches!(event, Event::FolderCreated(_, _))), "repeated Enter did not start another worker");
}

#[cfg(windows)]
#[test]
#[ignore = "spawns a local PowerShell in ConPTY; no accounts or network"]
fn conpty_session_starts_in_the_folder_created_by_the_modal() {
    let (mut a, rx) = folder_creation_app();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("native project 日本語");
    let proof = dir.path().join("native-cwd.txt");
    open_project_picker(&mut a);
    a.paste(&project.to_string_lossy());
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    finish_folder_creation(&mut a, &rx);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let mut launch = usage_launch_result(&rx);
    let cmd = launch.result.as_mut().unwrap();
    assert_eq!(cmd.cwd, project);
    // Keep the modal's launch directory; use a local shell to report the child's actual cwd.
    cmd.program = "powershell.exe".into();
    cmd.args = vec!["-NoLogo".into(), "-NoProfile".into(), "-NonInteractive".into(), "-Command".into(),
        format!("[IO.File]::WriteAllText('{}', (Get-Location).ProviderPath)", proof.to_string_lossy().replace('\'', "''"))];
    cmd.env.extend(["HOME", "USERPROFILE"].into_iter().map(|name| (name.into(), dir.path().to_string_lossy().into_owned())));
    a.handle(Event::Launched(launch));
    let deadline = Instant::now() + Duration::from_secs(15);
    let observed = loop {
        draw(&mut a);
        if let Ok(cwd) = std::fs::read_to_string(&proof) { break Some(cwd); }
        if Instant::now() >= deadline { break None; }
        if let Ok(event) = rx.recv_timeout(Duration::from_millis(30)) { a.handle(event); }
    };
    a.shutdown();
    assert_eq!(observed.as_deref(), Some(project.to_str().unwrap()), "the real child process must start in the created directory");
}

fn usage_launch_app() -> (App, std::sync::mpsc::Receiver<Event>) {
    testkit::isolate();
    let (tx, rx) = std::sync::mpsc::channel();
    let svc = Services::offline(fallback_settings(), tx.clone());
    (App::new(svc, tx, Opts { demo: true, fixed_demo: true, load_recents: false }), rx)
}

fn usage_launch_result(rx: &std::sync::mpsc::Receiver<Event>) -> Box<crate::services::Launched> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("usage click launches a session") {
            Event::Launched(result) => return result,
            _ => {}
        }
    }
}

#[test]
fn usage_rows_launch_the_clicked_account_or_harness_in_the_current_project() {
    use bro_core::Harness;
    for (h, profile) in [(Harness::Claude, None), (Harness::Codex, None), (Harness::Claude, Some("claude:work")), (Harness::Codex, Some("codex:team"))] {
        let (mut a, rx) = usage_launch_app();
        let project = tempfile::tempdir().unwrap();
        a.add_project(project.path().to_path_buf());
        key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
        a.usage_expanded = profile.is_some();
        draw(&mut a);
        let r = a.side_hits.iter().find_map(|(r, hit)| match hit {
            SideHit::LaunchUsage(agent, id) if *agent == h && id.as_deref() == profile => Some(*r),
            _ => None,
        }).unwrap();
        a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
        let launch = usage_launch_result(&rx);
        assert_eq!(launch.spec.harness, h);
        assert_eq!(launch.spec.profile_id.as_deref(), profile.or(Some(if h == Harness::Claude { "claude:local" } else { "codex:local" })));
        assert_eq!(launch.spec.cwd, project.path());
        assert!(launch.spec.resume.is_none());
        assert!(launch.spec.provider_id.is_none());
        assert_eq!(launch.place, Place::Tab);
        assert!(matches!(a.overlay, Overlay::None));
        let count = a.panes.len();
        a.handle(Event::Launched(launch));
        assert_eq!(a.panes.len(), count + 1);
    }
}

#[test]
fn proxy_mode_usage_rows_launch_on_all_of_a_familys_logins() {
    use bro_core::Harness;
    // a family's total, and one of its logins (a usage card, the profiles view), start on all of that family's
    // logins, as the launcher's proxy mode row does: no login named, the launch picks the one it runs as
    for (h, profile) in [(Harness::Claude, None), (Harness::Codex, None), (Harness::Claude, Some("claude:work")), (Harness::Codex, Some("codex:team"))] {
        let (mut a, rx) = usage_launch_app();
        a.svc.set_shared(true);
        a.launch_usage(h, profile.map(Into::into));
        let launch = usage_launch_result(&rx);
        assert_eq!((launch.spec.harness, launch.spec.profile_id.as_deref(), launch.spec.provider_id.as_deref()), (h, None, None), "{profile:?}");
        assert!(matches!(a.overlay, Overlay::None), "{profile:?}");
    }
    // expanded: each family's line launches, its logins' meters fold under it
    let (mut a, rx) = usage_launch_app();
    a.svc.set_shared(true);
    a.usage_expanded = true;
    let lines = a.usage_lines();
    let rows: Vec<(Option<Harness>, &str)> = lines.iter().map(|l| (l.harness, l.label.as_str())).collect();
    assert_eq!(rows[..7], [(Some(Harness::Claude), "claude"), (None, "local"), (None, "personal"), (None, "work"), (Some(Harness::Codex), "codex"), (None, "local"), (None, "team")]);
    assert!(lines[2].h5.is_some() && lines[2].profile.as_deref() == Some("claude:personal"), "a login keeps its own meter");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    draw(&mut a);
    assert!(!a.side_hits.iter().any(|(_, hit)| matches!(hit, SideHit::LaunchUsage(_, Some(p)) if !bro_core::profiles::is_gemini_id(p))), "no login to pick");
    let r = a.side_hits.iter().find_map(|(r, hit)| matches!(hit, SideHit::LaunchUsage(Harness::Codex, None)).then_some(*r)).expect("the codex line launches");
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
    let launch = usage_launch_result(&rx);
    assert_eq!((launch.spec.harness, launch.spec.profile_id), (Harness::Codex, None));
}

#[test]
fn usage_launch_starts_in_the_focused_sessions_project() {
    use bro_core::Harness;
    let (mut a, rx) = usage_launch_app();
    let picked = tempfile::tempdir().unwrap();
    a.add_project(picked.path().to_path_buf());
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    // a project picked in the sidebar holds while focus stays put
    a.follow_focus();
    assert_eq!(a.preferred_dir().as_deref(), Some(a.svc.project_for(picked.path()).root.as_path()));
    // moving focus onto a session makes its project the one new sessions start in
    let other = a.panes.iter()
        .filter_map(|(id, p)| p.as_term_ref().map(|t| (*id, t.meta.project.root.clone())))
        .find(|(id, _)| Some(*id) != a.focused())
        .expect("demo has a second session");
    a.focus_pane(other.0);
    a.side_focus = false;
    draw(&mut a);
    let r = a.side_hits.iter().find_map(|(r, hit)| matches!(hit, SideHit::LaunchUsage(Harness::Claude, None)).then_some(*r)).unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
    assert_eq!(usage_launch_result(&rx).spec.cwd, other.1);
}

#[test]
fn usage_disclosure_stays_separate_from_launch_and_full_usage_cards_launch() {
    let (mut a, rx) = usage_launch_app();
    // Make the Fable allowance visible, then verify the arrow is its own hit target.
    a.svc.update(|st| {
        let u = st.usage.get_mut("claude:work").unwrap().usage.as_mut().unwrap();
        u.scoped.push(("Fable".into(), bro_core::usage::Window { used_pct: 20.0, resets_at: None, window_mins: None }));
    });
    draw(&mut a);
    let arrow = a.side_hits.iter().find(|(_, h)| matches!(h, SideHit::Fable)).unwrap().0;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: arrow.x, row: arrow.y, modifiers: KeyModifiers::NONE });
    assert!(a.show_fable);
    assert!(!rx.try_iter().any(|e| matches!(e, Event::Launched(_))));
    let heading = a.side_hits.iter().find(|(_, h)| matches!(h, SideHit::UsageToggle)).unwrap().0;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: heading.x, row: heading.y, modifiers: KeyModifiers::NONE });
    assert!(a.usage_expanded);
    let expected_dir = a.preferred_dir().unwrap();
    a.open_view("usage");
    draw(&mut a);
    let inner = a.inner.iter().find(|(id, _)| Some(*id) == a.focused()).unwrap().1;
    // Third account card: work, including its meter rows rather than only the title.
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: inner.x + 8, row: inner.y + 2 + 2 * 5 + 1, modifiers: KeyModifiers::NONE });
    let launch = usage_launch_result(&rx);
    assert_eq!(launch.spec.profile_id.as_deref(), Some("claude:work"));
    assert_eq!(launch.spec.cwd, expected_dir);
}

#[test]
fn terminal_links_open_on_click_but_dragging_and_shift_keep_selection() {
    use crate::panes::term::Term;
    for mouse_mode in [false, true] {
        let mut a = app(true);
        let (tx, rx) = std::sync::mpsc::channel();
        a.tx = tx;
        let id = a.focused().unwrap();
        let meta = a.panes[&id].as_term_ref().unwrap().meta.clone();
        let mode = if mouse_mode { "\x1b[?1000h\x1b[?1006h" } else { "" };
        let output = format!("{mode}\x1b]8;;https://example.com/docs?a=1&b=2\x1b\\Read docs\x1b]8;;\x1b\\\r\nhttps://example.org/plain");
        a.panes.insert(id, Box::new(Term::fixed(meta, &output, a.svc.clone())));
        a.tabs[a.cur].zoom = true;
        a.side_focus = false;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, H)).unwrap();
        term.draw(|f| a.draw(f)).unwrap();
        let inner = a.inner.iter().find(|(pane, _)| *pane == id).unwrap().1;
        assert!(term.backend().buffer()[(inner.x, inner.y)].modifier.contains(ratatui::style::Modifier::UNDERLINED));
        assert!(term.backend().buffer()[(inner.x, inner.y + 1)].modifier.contains(ratatui::style::Modifier::UNDERLINED));
        let pos = Position { x: inner.x + 2, y: inner.y };
        let event = |kind, pos: Position, modifiers| MouseEvent { kind, column: pos.x, row: pos.y, modifiers };
        let opened = || rx.try_iter().filter_map(|ev| if let Event::OpenLink(uri) = ev { Some(uri) } else { None }).collect::<Vec<_>>();
        let modifier = if mouse_mode { KeyModifiers::CONTROL } else { KeyModifiers::NONE };

        if mouse_mode {
            a.mouse(event(MouseEventKind::Down(MouseButton::Left), pos, KeyModifiers::NONE));
            a.mouse(event(MouseEventKind::Up(MouseButton::Left), pos, KeyModifiers::NONE));
            assert!(opened().is_empty(), "unmodified clicks remain available to mouse-aware programs");
        }
        a.mouse(event(MouseEventKind::Down(MouseButton::Left), pos, modifier));
        assert!(opened().is_empty(), "a press alone must not open a link");
        a.mouse(event(MouseEventKind::Up(MouseButton::Left), pos, modifier));
        assert_eq!(opened(), ["https://example.com/docs?a=1&b=2"]);
        assert!(!a.copy_pending);

        let plain = Position { y: pos.y + 1, ..pos };
        a.mouse(event(MouseEventKind::Down(MouseButton::Left), plain, modifier));
        a.mouse(event(MouseEventKind::Up(MouseButton::Left), plain, modifier));
        assert_eq!(opened(), ["https://example.org/plain"]);

        a.mouse(event(MouseEventKind::Down(MouseButton::Left), pos, modifier));
        a.mouse(event(MouseEventKind::Drag(MouseButton::Left), Position { x: pos.x + 4, ..pos }, modifier));
        a.mouse(event(MouseEventKind::Up(MouseButton::Left), pos, modifier));
        assert!(opened().is_empty(), "a drag that returns to its starting cell is still a selection");
        assert!(a.copy_pending);
        let _ = draw(&mut a);

        a.mouse(event(MouseEventKind::Down(MouseButton::Left), pos, KeyModifiers::SHIFT));
        a.mouse(event(MouseEventKind::Up(MouseButton::Left), pos, KeyModifiers::SHIFT));
        assert!(opened().is_empty(), "shift reserves text selection");
        a.run_act(Act::Help);
        a.mouse(event(MouseEventKind::Down(MouseButton::Left), pos, modifier));
        a.mouse(event(MouseEventKind::Up(MouseButton::Left), pos, modifier));
        assert!(opened().is_empty(), "clicks on an overlay must not open links underneath");
    }
}

#[cfg(windows)]
#[test]
#[ignore = "spawns a local PowerShell in ConPTY; no accounts or network"]
fn conpty_output_keeps_named_hyperlinks_clickable() {
    use crate::panes::term::{Spawn, Term};
    let mut a = app(true);
    let (tx, rx) = std::sync::mpsc::channel();
    a.tx = tx;
    let dir = tempfile::tempdir().unwrap();
    let id = a.focused().unwrap();
    let mut meta = a.panes[&id].as_term_ref().unwrap().meta.clone();
    meta.cwd = dir.path().to_path_buf();
    meta.harness = None;
    meta.route_id = None;
    meta.cleanup.clear();
    let script = "[Console]::Write([char]27 + ']8;;https://example.com/native' + [char]7 + 'NATIVE-LINK' + [char]27 + ']8;;' + [char]7); Start-Sleep -Seconds 5";
    let spawn = Spawn {
        program: "powershell.exe".into(),
        args: vec!["-NoLogo".into(), "-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), script.into()],
        env: ["HOME", "USERPROFILE", "BRO_DIR", "CLAUDE_POOL_DIR", "BRO_CODEX_PROFILES_DIR"].into_iter()
            .map(|name| (name.into(), dir.path().to_string_lossy().into_owned())).collect(),
        ..Spawn::default()
    };
    a.panes.insert(id, Box::new(Term::new(meta, spawn, a.svc.clone())));
    a.tabs[a.cur].zoom = true;
    a.side_focus = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut hit = None;
    while Instant::now() < deadline {
        let _ = draw(&mut a);
        let inner = a.inner.iter().find(|(pane, _)| *pane == id).unwrap().1;
        hit = (0..inner.height).find_map(|row| (0..inner.width).find_map(|col| {
            (a.panes[&id].link_at(row, col).as_deref() == Some("https://example.com/native"))
                .then_some(Position { x: inner.x + col, y: inner.y + row })
        }));
        if hit.is_some() { break; }
        std::thread::sleep(Duration::from_millis(30));
    }
    let opened = hit.map(|pos| {
        for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
            a.mouse(MouseEvent { kind, column: pos.x, row: pos.y, modifiers: KeyModifiers::CONTROL });
        }
        rx.try_iter().any(|event| matches!(event, Event::OpenLink(ref uri) if uri == "https://example.com/native"))
    });
    a.shutdown();
    assert_eq!(opened, Some(true), "real ConPTY output must retain the hidden target through rendering and clicking");
}

#[test]
fn clipboard_shortcuts_and_terminal_paste_open_a_copied_project_path() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("copied project 日本語");
    std::fs::create_dir(&project).unwrap();
    let copied = format!("\"{}\"\r\n", project.display());
    let shortcuts = [
        None,
        Some((KeyCode::Char('v'), KeyModifiers::CONTROL)),
        Some((KeyCode::Char('V'), KeyModifiers::CONTROL | KeyModifiers::SHIFT)),
        Some((KeyCode::Insert, KeyModifiers::SHIFT)),
    ];
    for shortcut in shortcuts {
        let mut a = app(false);
        open_project_picker(&mut a);
        a.paste("old search");
        if let Some((code, modifiers)) = shortcut {
            key(&mut a, code, modifiers);
            let request = a.clipboard_request.expect("shortcut starts a clipboard read");
            a.handle(Event::ClipboardText(request, Some(copied.clone())));
        } else {
            a.handle(Event::Input(crossterm::event::Event::Paste(copied.clone())));
        }
        key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        assert!(a.open_projects.contains(&a.svc.project_for(&project).root));
        let Overlay::Launcher(l) = &a.overlay else { panic!("opening a pasted project shows the session picker") };
        assert_eq!(l.dir, a.svc.project_for(&project).root);
    }
}

#[test]
fn a_copied_folder_opens_as_a_project() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("copied folder");
    std::fs::create_dir(&project).unwrap();
    let mut a = app(false);
    a.handle(Event::ClipboardFolder(crate::folder::clipboard_folder(Some(&project.display().to_string()))));
    assert!(a.open_projects.contains(&a.svc.project_for(&project).root));
    let Overlay::Launcher(l) = &a.overlay else { panic!("opening a copied folder shows the session picker") };
    assert_eq!(l.dir, a.svc.project_for(&project).root);
}

#[test]
fn delayed_clipboard_reads_do_not_paste_into_a_new_popup() {
    let mut a = app(false);
    open_project_picker(&mut a);
    key(&mut a, KeyCode::Char('v'), KeyModifiers::CONTROL);
    let request = a.clipboard_request.unwrap();
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    open_project_picker(&mut a);
    a.handle(Event::ClipboardText(request, Some("C:\\wrong-project".into())));
    let Overlay::Launcher(l) = &a.overlay else { panic!("session dialog") };
    let p = l.project_picker.as_ref().expect("project picker");
    assert!(p.filter.is_empty(), "a dismissed input must not receive a late paste");
}

#[test]
fn paste_stays_in_the_focused_editor_or_terminal() {
    use std::cell::RefCell;
    use std::rc::Rc;
    struct Receiver(Rc<RefCell<Vec<String>>>);
    impl Pane for Receiver {
        fn title(&self) -> String { "paste receiver".into() }
        fn render(&mut self, _: &mut ratatui::Frame, _: Rect, _: &mut Cx) {}
        fn key(&mut self, _: KeyEvent, _: &mut Cx) -> bool { true }
        fn paste(&mut self, text: &str, _: &mut Cx) { self.0.borrow_mut().push(text.into()); }
        fn is_terminal(&self) -> bool { true }
    }
    let mut a = app(false);
    let received = Rc::new(RefCell::new(vec![]));
    let id = a.new_tab(Box::new(Receiver(received.clone())));
    a.side_focus = false;
    key(&mut a, KeyCode::Char('v'), KeyModifiers::CONTROL);
    a.handle(Event::ClipboardText(a.clipboard_request.unwrap(), Some("hello\n世界".into())));
    assert_eq!(*received.borrow(), vec!["hello\n世界"]);
    received.borrow_mut().clear();

    a.run_act(Act::Help);
    a.paste("must not reach the terminal");
    a.overlay = Overlay::None;
    a.renaming = Some((id, "new ".into()));
    a.paste("name\r\n");
    assert_eq!(a.renaming.take().unwrap().1, "new name");
    a.side_focus = true;
    a.side_filtering = true;
    a.paste("project\n");
    assert_eq!(a.side.filter, "project");
    a.side_filtering = false;
    a.paste("sidebar has no active input");
    assert_eq!(a.side.filter, "projectsidebar has no active input", "focused sidebar paste starts filtering without a separate input mode");
    a.run_act(Act::Palette);
    a.paste("theme ocean");
    assert_eq!(a.theme.name, "ocean", "pasted palette search preserves preview");
    assert!(received.borrow().is_empty(), "UI paste must never leak through to a terminal");
}

#[test]
fn ctrl_v_pastes_a_picture_into_a_terminal_as_it_does_in_focus_mode() {
    use std::cell::RefCell;
    use std::rc::Rc;
    struct Receiver(Rc<RefCell<Vec<String>>>, bool);
    impl Pane for Receiver {
        fn title(&self) -> String { "picture receiver".into() }
        fn render(&mut self, _: &mut ratatui::Frame, _: Rect, _: &mut Cx) {}
        fn key(&mut self, _: KeyEvent, _: &mut Cx) -> bool { true }
        fn paste(&mut self, text: &str, _: &mut Cx) { self.0.borrow_mut().push(text.into()); }
        fn is_terminal(&self) -> bool { self.1 }
    }
    let mut a = app(false);
    let received = Rc::new(RefCell::new(vec![]));
    let id = a.new_tab(Box::new(Receiver(received.clone(), true)));
    a.side_focus = false;
    // a terminal (not in focus mode) takes a clipboard picture, as focus mode's box does
    assert_eq!(a.picture_paste_target(), Some(id));
    let shot = std::env::temp_dir().join("bro-paste-test").join("paste-1.png").to_string_lossy().into_owned();
    a.handle(Event::Clipboard(id, Some(vec![shot.clone()]), KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL)));
    assert_eq!(*received.borrow(), vec![crate::clip::paste_form(&[shot])]);
    // never into a dialog, the sidebar or a rename
    a.run_act(Act::Help);
    assert_eq!(a.picture_paste_target(), None);
    a.overlay = Overlay::None;
    a.side_focus = true;
    assert_eq!(a.picture_paste_target(), None);
    a.side_focus = false;
    a.renaming = Some((id, String::new()));
    assert_eq!(a.picture_paste_target(), None);
    a.renaming = None;
    // a pane that isn't a terminal (an editor, a file view) has no use for one
    let other = a.new_tab(Box::new(Receiver(Rc::new(RefCell::new(vec![])), false)));
    a.side_focus = false;
    assert_eq!(a.focused(), Some(other));
    assert_eq!(a.picture_paste_target(), None);
}

#[test]
fn notifications_are_compact_and_top_right() {
    let mut a = app(false);
    a.toast(Kind::Info, "older notification");
    a.toast(Kind::Info, "newest notification");
    let s = shot(&mut a, "notifications-top-right");
    let rows: Vec<_> = s.lines().collect();
    assert!(rows[1].contains("newest notification"), "{s}");
    assert!(rows[2].contains("older notification"), "{s}");
    assert!(rows[1].find("newest notification").unwrap() > W as usize / 2);
    assert!(rows[3..].iter().all(|row| !row.contains("notification")));
    for (width, height) in [(8, 3), (20, 5), (60, 12), (100, 30)] {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        term.draw(|f| a.draw_toasts(f, f.area())).unwrap();
    }
}

#[test]
fn launcher_works_with_the_mouse() {
    use crate::launcher::{Focus, Hit, Item};
    let mut a = app(true);
    key(&mut a, KeyCode::Char('n'), KeyModifiers::ALT);
    let _ = draw(&mut a);
    let click = |a: &mut App, want: &dyn Fn(&Hit) -> bool| {
        let Overlay::Launcher(l) = &a.overlay else { panic!("launcher closed") };
        let (r, _) = *l.hits.iter().find(|(_, h)| want(h)).expect("hit");
        a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE });
        let _ = draw(a);
    };
    // the codex tab
    click(&mut a, &|h| *h == Hit::Harness(bro_core::Harness::Codex));
    let Overlay::Launcher(l) = &a.overlay else { panic!() };
    assert_eq!(l.harness, bro_core::Harness::Codex);
    // the openrouter row: first click selects, second opens the model list
    let row = {
        let items = l.items();
        let sel: Vec<&Item> = items.iter().filter(|i| !matches!(i, Item::Header(_))).collect();
        sel.iter().position(|i| matches!(i, Item::Account(acc) if acc.label == "OpenRouter")).unwrap()
    };
    click(&mut a, &|h| *h == Hit::Row(row));
    click(&mut a, &|h| *h == Hit::Row(row));
    let Overlay::Launcher(l) = &a.overlay else { panic!() };
    assert_eq!(l.focus, Focus::Models);
    // permission toggle by click
    click(&mut a, &|h| *h == Hit::Perm(bro_core::launch::Permission::Auto));
    let Overlay::Launcher(l) = &a.overlay else { panic!() };
    assert_eq!(l.permission, bro_core::launch::Permission::Auto);
    // a model: click selects, clicking it again launches
    click(&mut a, &|h| *h == Hit::Model(1));
    click(&mut a, &|h| *h == Hit::Model(1));
    assert!(matches!(a.overlay, Overlay::None), "launched");
    // clicking outside the launcher closes it
    key(&mut a, KeyCode::Char('n'), KeyModifiers::ALT);
    let _ = draw(&mut a);
    let Overlay::Launcher(l) = &a.overlay else { panic!() };
    assert_eq!(l.permission, bro_core::launch::Permission::Auto, "the next launcher opens on the mode picked last");
    assert_eq!(a.svc.settings().permission, bro_core::launch::Permission::Auto);
    // the × in the corner closes it
    click(&mut a, &|h| *h == Hit::Close);
    assert!(matches!(a.overlay, Overlay::None));
}

#[test]
fn launcher_fills_the_body_and_the_sidebar_beside_it_picks_its_project() {
    use crate::sidebar::Row;
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    a.open_projects.add(first.clone());
    a.open_projects.add(second.clone());
    a.pick_project(first.clone());
    let before = (a.cur, a.focused());
    a.open_launcher(None, Place::Tab);
    let _ = draw_buf(&mut a, 160, 40);
    let Overlay::Launcher(l) = &a.overlay else { panic!("launcher") };
    assert_eq!(l.area, a.body, "the launcher takes the body, like a view");
    assert!(a.side_area.width > 0, "the sidebar stays beside it");
    assert_eq!(l.dir, first);
    // clicking a project in the sidebar makes it the one the session starts in, and the launcher stays
    let rows = a.rows();
    let i = rows.iter().position(|r| matches!(r, Row::Project { root, .. } if *root == a.svc.project_for(&second).root)).unwrap();
    let r = a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::Row(j) if *j == i).then_some(*r)).expect("project row on screen");
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
    let Overlay::Launcher(l) = &a.overlay else { panic!("the launcher stays open") };
    assert_eq!(l.dir, a.svc.project_for(&second).root);
    assert_eq!(a.preferred_dir(), Some(a.svc.project_for(&second).root));
    crate::testkit::snapshot("launcher-in-body", 160, 40, |f| a.draw(f));
    // the sidebar's Continue switches its tab instead of opening another
    let _ = draw_buf(&mut a, 160, 40);
    let r = a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::Continue).then_some(*r)).unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 2, row: r.y, modifiers: KeyModifiers::NONE });
    assert!(matches!(a.overlay, Overlay::Launcher(ref l) if l.tab == crate::launcher::SessionTab::Continue));
    // esc goes back where you were
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::None));
    assert_eq!((a.cur, a.focused()), before);
}

#[test]
fn themes_render_graphite_by_default_and_paper() {
    let mut a = app(true);
    assert_eq!(a.theme.name, "graphite");
    let _ = shot(&mut a, "theme-graphite");
    a.theme = crate::theme::get("paper");
    let s = shot(&mut a, "theme-paper");
    assert!(s.contains("bro-cli-v2"));
}

#[test]
fn shift_click_stacks_sessions_and_a_plain_click_unstacks() {
    use crate::sidebar::Row;
    let mut a = app(true);
    let _ = draw(&mut a);
    let live: Vec<usize> = a.rows().iter().enumerate().filter(|(_, r)| matches!(r, Row::Live { .. })).map(|(i, _)| i).collect();
    let click = |a: &mut App, i: usize, shift: bool| {
        let _ = draw(a);
        let (r, _) = a.side_hits.iter().find(|(_, h)| matches!(h, SideHit::Row(x) if *x == i)).cloned().unwrap();
        let modifiers = if shift { KeyModifiers::SHIFT } else { KeyModifiers::NONE };
        a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 4, row: r.y, modifiers });
    };
    click(&mut a, live[0], false);
    click(&mut a, live[3], true);
    assert!(a.stacked(), "first session + the shift-clicked one");
    click(&mut a, live[4], true);
    assert_eq!(a.visible().len(), 3);
    let s = shot(&mut a, "stacked");
    assert_eq!(a.outer.len(), 3, "three panes drawn\n{s}");
    // shift-click one again: out of the stack
    click(&mut a, live[4], true);
    assert_eq!(a.stack.len(), 2);
    // a plain click shows just that session
    click(&mut a, live[1], false);
    assert!(!a.stacked());
    assert_eq!(a.visible().len(), 1);
}

#[test]
fn launcher_has_a_close_button() {
    use crate::launcher::Hit;
    let mut a = app(true);
    key(&mut a, KeyCode::Char('n'), KeyModifiers::ALT);
    let s = draw(&mut a);
    assert!(s.contains(" × "), "{s}");
    let Overlay::Launcher(l) = &a.overlay else { panic!() };
    let (r, _) = *l.hits.iter().find(|(_, h)| *h == Hit::Close).unwrap();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE });
    assert!(matches!(a.overlay, Overlay::None));
}

#[test]
fn projects_close_from_their_x_with_a_confirm_when_sessions_run() {
    use crate::sidebar::Row;
    let mut a = app(true);
    let _ = draw(&mut a);
    // a project with running sessions asks first, then closes them with it
    let (r, root) = a.side_hits.iter().find_map(|(r, h)| if let SideHit::CloseProject(root, live) = h { (*live > 0).then(|| (*r, root.clone())) } else { None }).expect("project ×");
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x, row: r.y, modifiers: KeyModifiers::NONE });
    assert!(matches!(a.overlay, Overlay::Confirm(_)));
    key(&mut a, KeyCode::Char('y'), KeyModifiers::NONE);
    let key_ = a.svc.project_for(&root).key;
    assert!(!a.rows().iter().any(|r| matches!(r, Row::Project { key, .. } if *key == key_)), "project gone");
    assert!(!a.live_infos().iter().any(|l| l.project_key == key_), "its sessions closed");
}

#[test]
fn new_session_above_projects_and_quick_actions_above_usage() {
    let mut a = app(true);
    let s = shot(&mut a, "new-session-strip");
    assert!(s.contains("+ New session") && s.contains("↻ Continue"), "{s}");
    let hit = |a: &App, want: SideHit| a.side_hits.iter().find(|(_, h)| format!("{h:?}") == format!("{want:?}")).map(|x| x.0).expect("strip button");
    let click = |a: &mut App, r: ratatui::layout::Rect| a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE });
    // the strip sits right above the usage block
    let usage = a.side_hits.iter().find(|(_, h)| matches!(h, SideHit::UsageToggle)).map(|x| x.0);
    let term = hit(&a, SideHit::Quick(None));
    if let Some(u) = usage {
        assert_eq!(term.y + 1, u.y, "quick actions right above usage");
    }
    // hovering an icon names it where the key hint was
    a.mouse(MouseEvent { kind: MouseEventKind::Moved, column: term.x + 2, row: term.y, modifiers: KeyModifiers::NONE });
    assert!(draw(&mut a).contains("Terminal"));
    // terminal: a new shell tab
    let n = a.panes.len();
    click(&mut a, term);
    assert_eq!(a.panes.len(), n + 1);
    // "+": the launcher
    let _ = draw(&mut a);
    let plus = hit(&a, SideHit::Launcher);
    click(&mut a, plus);
    assert!(matches!(a.overlay, Overlay::Launcher(_)));
    a.overlay = Overlay::None;
    // codex: launches straight away, or the launcher opens on codex when there's still a choice to make
    let _ = draw(&mut a);
    let codex = hit(&a, SideHit::Quick(Some(bro_core::Harness::Codex)));
    click(&mut a, codex);
    if let Overlay::Launcher(l) = &a.overlay {
        assert_eq!(l.harness, bro_core::Harness::Codex);
    }
}

#[test]
fn file_paths_link_once_confirmed_and_open_the_preview_and_agents_can_open_files() {
    use crate::file_view::{Body, Outcome as FileOutcome};
    use crate::panes::term::Term;
    let mut a = app(true);
    let (tx, rx) = std::sync::mpsc::channel();
    a.tx = tx;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/app.rs"), (1..=80).map(|n| format!("let line_{n} = {n};\n")).collect::<String>()).unwrap();
    let id = a.focused().unwrap();
    let mut meta = a.panes[&id].as_term_ref().unwrap().meta.clone();
    meta.cwd = dir.path().to_path_buf();
    meta.project = a.svc.project_for(dir.path());
    let sid = meta.sid.clone();
    // a URL, a real file with a line, a word that looks like a file but isn't one
    let output = "see https://example.com/x.rs and src/app.rs:42 or notes.txt\r\n";
    a.panes.insert(id, Box::new(Term::fixed(meta, output, a.svc.clone())));
    a.tabs[a.cur].zoom = true;
    a.side_focus = false;
    let _ = draw(&mut a);
    let inner = a.inner.iter().find(|(pane, _)| *pane == id).unwrap().1;
    let col = |s: &str| output.find(s).unwrap() as u16;
    assert!(a.panes[&id].link_at(0, col("src/app.rs")).is_none(), "not a link until it's known to be a file");
    a.panes[&id].as_term_ref().unwrap().resolve_file_links_now();
    let _ = draw(&mut a);
    let uri = a.panes[&id].link_at(0, col("src/app.rs") + 3).expect("confirmed files link");
    assert!(uri.starts_with("file:") && uri.ends_with("app.rs#L42"), "{uri}");
    assert!(a.panes[&id].link_at(0, col("notes.txt")).is_none(), "missing files never link");
    assert_eq!(a.panes[&id].link_at(0, col("example.com")).as_deref(), Some("https://example.com/x.rs"), "URLs win");

    // click: the preview opens at line 42 (loaded off the UI thread)
    let pos = Position { x: inner.x + col("src/app.rs") + 2, y: inner.y };
    for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
        a.mouse(MouseEvent { kind, column: pos.x, row: pos.y, modifiers: KeyModifiers::NONE });
    }
    assert!(!rx.try_iter().any(|e| matches!(e, Event::OpenLink(_))), "file links preview in bro, not the OS");
    let pump = |a: &mut App| {
        let ev = rx.recv_timeout(Duration::from_secs(10)).expect("the preview loads");
        a.handle(ev);
    };
    pump(&mut a);
    let Overlay::File(v) = &a.overlay else { panic!("preview open") };
    assert!(matches!(v.body, Body::Text(_)) && v.line == Some(42));
    let screen = draw(&mut a);
    assert!(screen.contains("let line_42 = 42;") && screen.contains("src/app.rs:42"), "{screen}");
    // @ mentions it to the agent and closes
    key(&mut a, KeyCode::Char('@'), KeyModifiers::NONE);
    assert!(!a.overlay.is_open());
    let sent = String::from_utf8_lossy(&a.panes.get_mut(&id).unwrap().as_term().unwrap().sent).into_owned();
    assert_eq!(sent, "@src/app.rs ");

    // an agent's `bro open` in the session you're looking at: the preview opens
    a.bridge_command(bro_bridge::BridgeCommand::OpenFile { id: sid.clone(), path: dir.path().join("src/app.rs"), line: Some(7), column: None });
    assert!(matches!(&a.overlay, Overlay::File(v) if v.line == Some(7)));
    pump(&mut a);
    a.file_view_outcome(FileOutcome::Close);
    // …elsewhere: a toast, and prefix f shows it
    a.side_focus = true;
    a.bridge_command(bro_bridge::BridgeCommand::OpenFile { id: sid, path: dir.path().join("src/app.rs"), line: Some(9), column: None });
    assert!(!a.overlay.is_open());
    assert!(a.toasts.items.iter().any(|t| t.text.contains("opened src/app.rs:9")), "{:?}", a.toasts.items.iter().map(|t| &t.text).collect::<Vec<_>>());
    a.side_focus = false;
    a.run_act(Act::OpenedFile);
    assert!(matches!(&a.overlay, Overlay::File(v) if v.line == Some(9)));
}

#[test]
fn files_without_a_terminal_preview_open_in_the_system_viewer_without_enter() {
    use bro_bridge::file_preview::ResolveRoots;

    let mut a = app(true);
    let (tx, rx) = std::sync::mpsc::channel();
    a.tx = tx;
    let dir = tempfile::tempdir().unwrap();
    let roots = ResolveRoots { cwd: dir.path().to_path_buf(), project: None };

    for (name, bytes) in [("photo.png", &b"image"[..]), ("archive.bin", &b"\0binary"[..])] {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        a.open_file_view(None, roots.clone(), name.into(), None, None, None);
        let Event::FileView(loaded) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else { panic!("file load") };
        a.handle(Event::FileView(loaded));
        assert!(!a.overlay.is_open(), "{name} should open without a second keypress");
        let Event::OpenLink(uri) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else { panic!("system viewer request") };
        assert_eq!(uri, crate::panes::links::file_uri(&path, None, None).unwrap());
    }

    a.open_file_view(None, roots, "missing.pdf".into(), None, None, None);
    let Event::FileView(loaded) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else { panic!("missing file result") };
    a.handle(Event::FileView(loaded));
    assert!(matches!(&a.overlay, Overlay::File(v) if matches!(v.body, crate::file_view::Body::Failed { path: None, .. })));
    assert!(rx.try_recv().is_err(), "a missing file must not open the system viewer");
}

/// A Claude pane over a fixture transcript (no process): `lines` as JSONL, fixed `activity`.
fn insight_pane(a: &mut App, dir: &std::path::Path, lines: &[serde_json::Value], activity: Activity) -> (PaneId, String) {
    use crate::panes::insights::Insights;
    use crate::panes::term::{Spawn, Term};
    let id = a.focused().unwrap();
    let mut meta = a.panes[&id].as_term_ref().unwrap().meta.clone();
    meta.harness = Some(bro_core::Harness::Claude);
    meta.cwd = dir.to_path_buf();
    meta.project = a.svc.project_for(dir);
    meta.name = Some("Pinky".into());
    meta.renamed = true;
    let sid = meta.sid.clone();
    let transcript = dir.join("session.jsonl");
    std::fs::write(&transcript, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    let mut t = Term::fixed(meta, "working on it\r\n", a.svc.clone());
    t.demo_activity = Some(activity);
    t.set_insights(Insights::from_transcript(bro_core::Harness::Claude, &transcript, None));
    t.set_launch(Spawn { program: "claude".into(), ..Spawn::default() });
    a.panes.insert(id, Box::new(t));
    (id, sid)
}

#[test]
fn a_pending_question_tool_means_needs_you_even_when_the_screen_reads_working() {
    use serde_json::json;
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    let ask = json!({"type":"assistant","timestamp":"2026-10-02T10:00:00Z","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"AskUserQuestion","input":{"questions":[{"header":"Color","question":"Which color do you prefer?"}]}}]}});
    let (id, _) = insight_pane(&mut a, dir.path(), &[ask.clone()], Activity::Working);
    let term = a.panes.get_mut(&id).unwrap().as_term().unwrap();
    // Claude's question menu ends "esc to cancel", which the screen scan reads as working.
    term.set_screen_status(Some(Activity::Working));
    assert_eq!(a.panes[&id].activity(), Some(Activity::Blocked));
    a.after_events();
    assert_eq!(a.notes.get(&id).map(String::as_str), Some("⏸ Question: Color"));

    // Answered: the tool result arrives and the screen's own status is back in charge.
    let answered = json!({"type":"user","timestamp":"2026-10-02T10:00:05Z","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"red"}]}});
    let (id, _) = insight_pane(&mut a, dir.path(), &[ask, answered], Activity::Working);
    a.panes.get_mut(&id).unwrap().as_term().unwrap().set_screen_status(Some(Activity::Working));
    assert_eq!(a.panes[&id].activity(), Some(Activity::Working));
}

#[test]
fn agent_panes_say_why_they_wait_and_list_the_files_they_touched_or_sent() {
    use serde_json::json;
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/app.rs"), (1..=40).map(|n| format!("let line_{n} = {n};\n")).collect::<String>()).unwrap();
    let p = |s: &str| dir.path().join(s).to_string_lossy().into_owned();
    let sid = "0b6e3c1e-0000-4000-8000-0000000000aa";
    let lines = [
        json!({"type":"assistant","timestamp":"2026-10-02T10:00:00Z","sessionId":sid,"message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":p("src/app.rs"),"old_string":"a","new_string":"b"}}]}}),
        json!({"type":"user","timestamp":"2026-10-02T10:00:01Z","sessionId":sid,"message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]},"toolUseResult":{"filePath":p("src/app.rs"),"structuredPatch":[{"newStart":12}]}}),
        json!({"type":"assistant","timestamp":"2026-10-02T10:00:02Z","sessionId":sid,"message":{"id":"m2","content":[{"type":"tool_use","id":"t2","name":"SendUserFile","input":{"files":[p("src/app.rs")],"caption":"the change"}}]}}),
        json!({"type":"user","timestamp":"2026-10-02T10:00:03Z","sessionId":sid,"message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":"1 file delivered"}]}}),
        json!({"type":"assistant","timestamp":"2026-10-02T10:00:04Z","sessionId":sid,"message":{"id":"m3","content":[{"type":"tool_use","id":"t3","name":"Bash","input":{"command":"npm publish","description":"Publish the package"}}]}}),
    ];
    let (id, _) = insight_pane(&mut a, dir.path(), &lines, Activity::Blocked);
    a.after_events();
    assert_eq!(a.notes.get(&id).map(String::as_str), Some("⏸ Bash: Publish the package"));
    let screen = draw(&mut a);
    assert!(screen.contains("⏸ Bash: Publish the package"), "the sidebar's second line says why it waits:\n{screen}");

    // prefix F: what it sent, then what it touched; enter previews at the line
    a.side_focus = false;
    a.run_act(Act::AgentFiles);
    let Overlay::AgentFiles(v) = &a.overlay else { panic!("agent files open") };
    let rows: Vec<(&str, &str, Option<u32>)> = v.items.iter().map(|i| (i.kind, i.shown.as_str(), i.line)).collect();
    assert_eq!(rows, vec![("sent", "src/app.rs", None), ("edit", "src/app.rs", Some(12))]);
    let screen = draw(&mut a);
    assert!(screen.contains("sent to you") && screen.contains("touched") && screen.contains("src/app.rs:12") && screen.contains("the change"), "{screen}");
    key(&mut a, KeyCode::Char('j'), KeyModifiers::NONE);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(&a.overlay, Overlay::File(v) if v.line == Some(12)), "the preview opens at the edit");

    // a shell has nothing to list
    a.overlay = Overlay::None;
    let shell = a.panes.keys().copied().find(|k| *k != id && a.panes[k].as_term_ref().is_some_and(|t| t.meta.harness.is_none()));
    if let Some(shell) = shell {
        a.focus_pane(shell);
        a.run_act(Act::AgentFiles);
        assert!(matches!(&a.overlay, Overlay::AgentFiles(v) if v.items.is_empty() && v.empty.contains("shell")));
    }
}

#[test]
fn a_bridge_that_learns_of_a_session_late_is_told_its_transcript() {
    use serde_json::json;
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    let said = json!({"type":"assistant","timestamp":"2026-10-02T10:00:00Z","message":{"id":"m1","content":[{"type":"text","text":"Shipped the landing page."}]}});
    let (id, sid) = insight_pane(&mut a, dir.path(), &[said], Activity::Idle);
    let cfg = bro_bridge::BridgeConfig { port: 0, automatic_port: false, bind: "127.0.0.1".into(), data_root: dir.path().join("bridge"), web_interface: false };
    let bridge = bro_bridge::Bridge::start_with(cfg, bro_bridge::StartOptions { import_legacy_token: false }, Box::new(|_| {})).unwrap();
    a.svc.set_bridge(Some(bridge.clone()));
    // told before the bridge knows the session (a window's panes attach before its bridge starts): not kept
    a.update_insights();
    assert!(bridge.agent_files(&sid).is_none());
    // then it learns of it: told again, though nothing in the transcript moved
    let meta = a.panes[&id].as_term_ref().unwrap().bridge_meta(&crate::panes::term::Spawn::default(), None);
    a.svc.bridge_register(meta.clone());
    a.update_insights();
    assert_eq!(bridge.agent_files(&sid).and_then(|f| f.transcript), Some(dir.path().join("session.jsonl")));
    // announced again (a pane restarting), the bridge keeps it
    a.svc.bridge_register(meta);
    a.update_insights();
    assert!(bridge.agent_files(&sid).and_then(|f| f.transcript).is_some());
    a.svc.set_bridge(None);
    bridge.shutdown();
}

#[test]
fn a_recap_is_generated_once_for_a_wait_nobody_looked_at() {
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    let sid = "0b6e3c1e-0000-4000-8000-0000000000bb";
    let lines = [json!({"type":"assistant","timestamp":"2026-10-02T10:00:00Z","sessionId":sid,"message":{"id":"m1","content":[{"type":"text","text":"Refactored the parser. Tests pass."}]}})];
    let (id, _) = insight_pane(&mut a, dir.path(), &lines, Activity::Idle);
    a.done.insert(id);
    let runs = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = runs.clone();
    a.recaps.runner = std::sync::Arc::new(move |job| {
        assert_eq!(job.session_id, "0b6e3c1e-0000-4000-8000-0000000000bb");
        seen.fetch_add(1, Ordering::SeqCst);
        Ok(("You refactored the parser; next is the release.".into(), Some(0.02)))
    });
    // the last message is the recap until a generated one exists
    a.update_insights();
    assert_eq!(a.notes.get(&id).map(String::as_str), Some("↳ Refactored the parser."));
    // looking at it: never
    a.term_focused = true;
    a.recaps.skew = Duration::from_secs(200);
    a.update_insights();
    assert_eq!(runs.load(Ordering::SeqCst), 0, "not while you're looking at it");
    // unseen, but not for 180 s since you looked
    a.term_focused = false;
    a.recaps.skew = Duration::from_secs(300);
    a.update_insights();
    assert_eq!(runs.load(Ordering::SeqCst), 0, "the clock restarts when you looked");
    a.recaps.skew = Duration::from_secs(400);
    a.update_insights();
    assert_eq!(runs.load(Ordering::SeqCst), 1, "one recap after 180 s unseen");
    a.update_insights(); // the next batch (the pane's wake) shows it
    assert_eq!(a.notes.get(&id).map(String::as_str), Some("↳ You refactored the parser; next is the release."));
    a.recaps.skew = Duration::from_secs(4000);
    a.update_insights();
    assert_eq!(runs.load(Ordering::SeqCst), 1, "once per wait");
    let view = a.pane_view(id).unwrap();
    assert_eq!(view.recap.map(|r| r.source), Some(bro_core::recap::Source::Generated));
}

/// A fixed pane sized by its tile like a live one, watched by `viewers` remote clients.
fn remote_pane(a: &mut App, transcript: &str, viewers: Option<usize>) -> PaneId {
    use crate::panes::term::Term;
    let mut meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
    meta.sid = format!("remote-{}", a.panes.len()); // its own bridge session
    let mut t = Term::fixed(meta, transcript, a.svc.clone());
    t.test_sized = true;
    t.test_viewers = viewers;
    a.new_tab(Box::new(t))
}

fn term_of(a: &mut App, id: PaneId) -> &mut crate::panes::term::Term {
    a.panes.get_mut(&id).unwrap().as_term().unwrap()
}

/// The text of tile row `row` of pane `id` as drawn.
fn tile_row(a: &mut App, id: PaneId, row: u16) -> String {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, H)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    let inner = a.inner.iter().find(|(i, _)| *i == id).unwrap().1;
    let buf = term.backend().buffer();
    (inner.x..inner.right()).map(|x| buf[(x, inner.y + row)].symbol().to_string()).collect::<String>().trim_end().to_string()
}

#[test]
fn a_remotely_watched_session_gets_a_minimum_size_and_the_tile_shows_its_bottom_left() {
    let mut a = app(true);
    let id = remote_pane(&mut a, "", Some(1));
    draw(&mut a);
    let screen = draw(&mut a); // the header is laid out before the pane resizes in a frame
    let inner = a.inner.iter().find(|(i, _)| *i == id).unwrap().1;
    assert!(inner.height < 50 && inner.width > 80, "the test tile is short and wide: {inner:?}");
    assert_eq!(term_of(&mut a, id).size(), (50, inner.width), "rows grow to the minimum, the wide tile keeps its width");
    assert!(screen.contains(&format!("⇲ {}×50 remote", inner.width)), "the header says why:\n{screen}");

    // Fill the taller screen: the tile shows its last rows, the first ones are above it.
    let lines: String = (1..=120).map(|n| format!("line {n:03}\r\n")).collect();
    term_of(&mut a, id).feed(lines.as_bytes());
    term_of(&mut a, id).feed(b"see https://example.com/native here\r\n Do you want to proceed?\r\n \xe2\x9d\xaf 1. Yes\r\n   2. No\r\n");
    let hidden = 50 - inner.height; // the cursor sits on the last screen row
    let last = inner.height - 1;
    assert_eq!(tile_row(&mut a, id, last), "", "the cursor's (empty) row is the tile's last");
    assert_eq!(tile_row(&mut a, id, last - 1), "   2. No");
    assert_eq!(tile_row(&mut a, id, last - 4), "see https://example.com/native here");
    // Screen row `hidden` is the tile's top row; the rows above it are not drawn.
    let first_shown: u16 = 120 - (50 - 5 - hidden) + 1; // 5 rows of prompt + cursor below the numbered lines
    assert_eq!(tile_row(&mut a, id, 0), format!("line {first_shown:03}"));

    // Every tile-relative lookup is shifted by the hidden rows: links, prompt options, clicks.
    let col = |s: &str, needle: &str| s.find(needle).unwrap() as u16;
    let url_row = last - 4;
    assert_eq!(
        a.panes[&id].link_at(url_row, col("see https://example.com/native here", "example") ).as_deref(),
        Some("https://example.com/native")
    );
    term_of(&mut a, id).demo_activity = Some(Activity::Blocked);
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: inner.x + 6, row: inner.y + last - 1, modifiers: KeyModifiers::NONE });
    assert_eq!(std::mem::take(&mut term_of(&mut a, id).sent), b"\x1b[B\r", "the option on the clicked tile row");
    term_of(&mut a, id).demo_activity = None;
    // A program that tracks the mouse gets screen rows, not tile rows.
    term_of(&mut a, id).feed(b"\x1b[?1000h\x1b[?1006h");
    draw(&mut a);
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: inner.x + 2, row: inner.y, modifiers: KeyModifiers::NONE });
    let sent = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert_eq!(sent, format!("\x1b[<0;3;{}M", hidden + 1), "tile row 0 is screen row {hidden}");
    term_of(&mut a, id).feed(b"\x1b[?1000l\x1b[?1006l");

    // Scrolling up first reveals the hidden screen rows, then the scrollback.
    let wheel = |a: &mut App| a.mouse(MouseEvent { kind: MouseEventKind::ScrollUp, column: inner.x + 2, row: inner.y + 2, modifiers: KeyModifiers::NONE });
    wheel(&mut a);
    assert_eq!(tile_row(&mut a, id, 0), format!("line {:03}", first_shown - 3));
    for _ in 0..((hidden as usize + 3) / 3 + 1) {
        wheel(&mut a);
    }
    let top = tile_row(&mut a, id, 0);
    let n: u16 = top.trim_start_matches("line ").parse().unwrap();
    assert!(n < first_shown - hidden, "past the screen's top, into the scrollback: {top}");
}

#[test]
fn the_remote_minimum_needs_a_viewer_outlives_it_briefly_and_can_be_turned_off() {
    let mut a = app(true);
    let id = remote_pane(&mut a, "", Some(0));
    draw(&mut a);
    let inner = a.inner.iter().find(|(i, _)| *i == id).unwrap().1;
    let tile = (inner.height, inner.width);
    assert_eq!(term_of(&mut a, id).size(), tile, "nobody watches: the tile's size");
    assert!(!draw(&mut a).contains("remote"));

    term_of(&mut a, id).test_viewers = Some(1);
    draw(&mut a);
    assert_eq!(term_of(&mut a, id).size(), (50, inner.width));
    term_of(&mut a, id).test_viewers = Some(0);
    draw(&mut a);
    assert_eq!(term_of(&mut a, id).size(), (50, inner.width), "held through the grace period");
    term_of(&mut a, id).test_skew = std::time::Duration::from_secs(16);
    draw(&mut a);
    assert_eq!(term_of(&mut a, id).size(), tile, "back to the tile after it");

    // 0 turns an axis off; the other still applies.
    a.svc.update(|st| {
        st.settings.bridge.remote_min_rows = 0;
        st.settings.bridge.remote_min_cols = inner.width + 20;
    });
    term_of(&mut a, id).test_viewers = Some(1);
    draw(&mut a);
    let screen = draw(&mut a);
    assert_eq!(term_of(&mut a, id).size(), (inner.height, inner.width + 20));
    assert!(screen.contains(&format!("⇲ {}×{} remote", inner.width + 20, inner.height)), "{screen}");
}

#[test]
fn hidden_panes_get_the_remote_minimum_without_being_drawn() {
    let mut a = app(true);
    let id = remote_pane(&mut a, "", Some(0));
    draw(&mut a);
    let inner = a.inner.iter().find(|(i, _)| *i == id).unwrap().1;
    // Put another tab in front: this pane is no longer drawn.
    let mut meta = a.panes[&id].as_term_ref().unwrap().meta.clone();
    meta.sid = "another-session".into();
    let other = a.new_tab(Box::new(crate::panes::term::Term::fixed(meta, "", a.svc.clone())));
    draw(&mut a);
    assert!(!a.visible().contains(&id) && a.visible().contains(&other));
    // A phone opens the hidden session: the tick that polls hidden panes grows it.
    term_of(&mut a, id).test_viewers = Some(1);
    a.handle(Event::Wake(id.into()));
    assert_eq!(term_of(&mut a, id).size(), (50, inner.width));
    // A remote resize request for a hidden pane is its new local size, still grown to the minimum.
    let sid = term_of(&mut a, id).meta.sid.clone();
    a.bridge_command(bro_bridge::BridgeCommand::Resize { id: sid, cols: 60, rows: 20 });
    assert_eq!(term_of(&mut a, id).size(), (50, 80));
    term_of(&mut a, id).test_viewers = Some(0);
    term_of(&mut a, id).test_skew = std::time::Duration::from_secs(16);
    a.handle(Event::Wake(id.into()));
    assert_eq!(term_of(&mut a, id).size(), (20, 60), "the phone left: what was asked for");
}

#[test]
fn usage_info_icon_opens_token_stats_in_two_tabs() {
    use bro_core::profiles::{Profile, ProfileKind};
    testkit::isolate();
    let (tx, rx) = std::sync::mpsc::channel();
    let svc = Services::without_workers_for_test(fallback_settings(), tx.clone());
    let mut a = App::new(svc, tx, Opts { demo: false, fixed_demo: true, load_recents: false });
    // Use fixture logs so this exercises the normal stats scan without touching real conversations.
    let home = tempfile::tempdir().unwrap();
    let now = crate::util::now_secs();
    let iso = |s: i64| chrono::DateTime::from_timestamp(s, 0).unwrap().to_rfc3339();
    let claude = home.path().join("claude");
    std::fs::create_dir_all(claude.join("projects").join("p")).unwrap();
    std::fs::write(claude.join("stats-cache.json"), serde_json::json!({ "modelUsage": { "m": { "inputTokens": 9_000_000_000u64 } }, "lastComputedDate": "2099-01-01" }).to_string()).unwrap();
    std::fs::write(claude.join("projects").join("p").join("s.jsonl"), format!("{}\n", serde_json::json!({ "timestamp": iso(now - 60), "requestId": "r", "message": { "id": "m", "usage": { "input_tokens": 1_500_000, "output_tokens": 0 } } }))).unwrap();
    let codex = home.path().join("codex");
    std::fs::create_dir_all(codex.join("sessions")).unwrap();
    let u = serde_json::json!({ "input_tokens": 2_000_000, "cached_input_tokens": 0, "output_tokens": 500_000 });
    std::fs::write(codex.join("sessions").join("rollout.jsonl"), format!("{}\n", serde_json::json!({ "timestamp": iso(now - 60), "payload": { "type": "token_count", "info": { "total_token_usage": u, "last_token_usage": u } } }))).unwrap();
    let login = |id: &str, kind, dir: &std::path::Path| Profile { id: id.into(), kind, name: "local".into(), dir: dir.to_path_buf(), authenticated: true, plan: None, tier: None, identity: None, email: None };
    a.svc.update(|st| st.profiles = crate::services::Avail::Ready(vec![login("claude:local", ProfileKind::ClaudeLocal, &claude), login("codex:local", ProfileKind::CodexLocal, &codex)]));

    draw(&mut a);
    let info = a.side_hits.iter().find(|(_, h)| matches!(h, SideHit::Stats)).expect("ⓘ on usage left").0;
    let heading = a.side_hits.iter().find(|(_, h)| matches!(h, SideHit::UsageToggle)).unwrap().0;
    assert!(heading.contains(ratatui::layout::Position { x: info.x, y: info.y }), "the ⓘ sits on the usage header");
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: info.x, row: info.y, modifiers: KeyModifiers::NONE });
    assert!(!a.usage_expanded, "the ⓘ doesn't toggle the usage block");
    let id = a.focused().unwrap();
    assert_eq!(a.panes[&id].view(), Some("stats"));

    draw(&mut a); // starts the scan
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("the scan finishes") {
            Event::Wake(w) if w.id == id => {
                w.acknowledge();
                break;
            }
            _ => {}
        }
    }
    let s = draw(&mut a);
    assert!(s.contains("lifetime") && s.contains("9.00B") && s.contains("2.50M"), "{s}");
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains("24h") && s.contains("1.50M") && s.contains("4.00M"), "{s}");
}

#[test]
fn settings_view_switches_presets_and_overrides_switches() {
    let mut a = app(false);
    a.run_act(Act::Settings);
    let id = a.focused().expect("settings pane");
    assert_eq!(a.panes[&id].view(), Some("settings"));
    let screen = draw(&mut a);
    // every section is listed down the left; Appearance is open first, and only its settings show
    for s in ["Appearance", "Sessions", "Voice", "Caveman", "Watchdog", "Claude Code", "bro mod", "Integrations", "Skills", "Updates"] {
        assert!(screen.contains(s), "{s}: {screen}");
    }
    assert!(screen.contains("Summary screensaver") && !screen.contains("Auto-resume"), "{screen}");
    let recaps = a.svc.settings().insights.generate_recaps;
    // the summary screensaver: off, then steps through its waits
    select_settings_row(&mut a, "Summary screensaver");
    assert_eq!(a.svc.settings().summary_screensaver_secs, 0);
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().summary_screensaver_secs, 60);
    assert!(draw(&mut a).contains("after 1 min"));
    key(&mut a, KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().summary_screensaver_secs, 0);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // shared tile borders
    assert!(!a.svc.settings().shared_borders, "off until you try it");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().shared_borders);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().shared_borders);
    // the session tabs are always on: only what crowded ones do is a choice
    assert!(!draw(&mut a).contains("Project tabs"));
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // crowded session tabs
    assert_eq!(a.svc.settings().tab_overflow, bro_core::config::TabOverflow::Scroll);
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().tab_overflow, bro_core::config::TabOverflow::Stack);
    key(&mut a, KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().tab_overflow, bro_core::config::TabOverflow::Scroll);
    for _ in 0..2 {
        key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    }
    // on into Sessions: auto-approve (off by default) and recaps toggle in place
    { let s = draw(&mut a); assert!(s.contains("Auto-resume") && s.contains("Auto-approve prompts") && !s.contains("Summary screensaver"), "{s}"); }
    assert!(!a.svc.settings().auto_approve);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().auto_approve);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // recaps
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().insights.generate_recaps, !recaps);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // proxy mode
    { let s = draw(&mut a); assert!(s.contains("Proxy mode") && s.contains("every signed-in login serves new sessions"), "{s}"); }
    assert!(!a.svc.settings().proxy.shared, "off until you turn it on");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().proxy.shared);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().proxy.shared);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // compression
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // session status indicators
    { let s = draw(&mut a); assert!(s.contains("Session status indicators"), "{s}"); }
    assert!(a.svc.settings().insights.attention_indicators);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().insights.attention_indicators);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().insights.attention_indicators);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // keep sessions running
    { let s = draw(&mut a); assert!(s.contains("Keep sessions running") && s.contains("not running"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // keep working while closed
    { let s = draw(&mut a); assert!(s.contains("Keep working while bro is closed"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // the session server
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // start at sign-in
    { let s = draw(&mut a); assert!(s.contains("Start at sign-in") && s.contains("no admin"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // protect phone media
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // Slop Collector: off, so its choices stay out of the way
    { let s = draw(&mut a); assert!(s.contains("Slop Collector") && s.contains("beta") && s.contains("WHAT IT LEAVES ALONE") && !s.contains("Clean up now"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // Voice: dictation
    { let s = draw(&mut a); assert!(s.contains("Dictate with OpenAI") && s.contains("Push-to-talk key") && !s.contains("Auto-resume"), "{s}"); }
    select_settings_row(&mut a, "Enable push-to-talk");
    assert!(a.svc.settings().voice.enabled);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().voice.enabled);
    assert!(!draw(&mut a).contains("Push-to-talk key"));
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().voice.enabled);
    select_settings_row(&mut a, "Caveman");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE); // off → caveman
    assert_eq!(a.svc.settings().caveman.active(), Some(bro_core::caveman::Level::Caveman));
    { let s = draw(&mut a); let top = s.lines().next().unwrap_or_default(); assert!(!top.contains("caveman"), "no badge beside the settings gear: {top}"); }
    key(&mut a, KeyCode::Left, KeyModifiers::NONE); // back to off
    assert_eq!(a.svc.settings().caveman.active(), None);
    assert!(a.svc.settings().caveman.used);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // subagents
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().caveman.subagents);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // watchdog prompt: opens the editor
    { let s = draw(&mut a); assert!(s.contains("Watchdog prompt") && s.contains("bro's default"), "{s}"); }
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::WatchdogPrompt(_)));
    { let s = draw(&mut a); assert!(s.contains("watchdog prompt") && s.contains("You are bro's watchdog"), "{s}"); }
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!a.overlay.is_open());
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // wake after
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().watchdog.idle_secs, 120);
    key(&mut a, KeyCode::Char('r'), KeyModifiers::NONE);
    assert_eq!(a.svc.settings().watchdog.idle_secs, 60);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // reviewer
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // reviewer model
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().watchdog.model, "fable");
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // wake-up budget
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // agent teams, first of Claude Code: on unless you turn them off
    assert!(a.svc.settings().claude_env.agent_teams());
    { let s = draw(&mut a); assert!(s.contains("AGENT TEAMS") && s.contains("Teammate model") && s.contains("none running"), "{s}"); }
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().claude_env.agent_teams());
    key(&mut a, KeyCode::Char('r'), KeyModifiers::NONE); // r: bro's default
    assert!(a.svc.settings().claude_env.agent_teams());
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // teammate model: the lead's
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().claude_env.overrides.get("teammate_model").map(String::as_str), Some("opus"));
    key(&mut a, KeyCode::Char('r'), KeyModifiers::NONE);
    assert!(a.svc.settings().claude_env.overrides.is_empty());
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // skip agent summaries: opt-in
    assert!(!a.svc.settings().claude_env.skip_agent_summaries());
    assert!(draw(&mut a).contains("Original post by Flamerix AI"));
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().claude_env.skip_agent_summaries());
    key(&mut a, KeyCode::Char('r'), KeyModifiers::NONE);
    assert!(!a.svc.settings().claude_env.skip_agent_summaries());
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // Claude preset
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE); // Standard → Quiet
    assert_eq!(a.svc.settings().claude_env.preset, "quiet");
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // error reports: preset says off
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE); // → Claude default, an override
    assert_eq!(a.svc.settings().claude_env.summary(), "Quiet + 1 change");
    let screen = shot(&mut a, "settings");
    assert!(screen.contains("+ 1 change") && screen.contains("changed"), "{screen}");
    // the launch preview sits below the last switch
    let knobs = bro_core::claude_env::KNOBS.iter().filter(|k| k.group != bro_core::claude_env::Group::Teams).count();
    for _ in 1..knobs {
        key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    }
    let screen = draw(&mut a);
    assert!(screen.contains("CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY=1"), "{screen}");
    for _ in 1..knobs {
        key(&mut a, KeyCode::Up, KeyModifiers::NONE); // back to error reports
    }
    key(&mut a, KeyCode::Char('r'), KeyModifiers::NONE);
    assert_eq!(a.svc.settings().claude_env.summary(), "Quiet");
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE); // tab: on to the bro mod, its switch first: off until you turn it on
    { let s = draw(&mut a); assert!(s.contains("bro's mod for Claude Code") && s.contains("Load the mod") && !s.contains("Theme voice"), "{s}"); }
    assert_eq!(a.svc.settings().claude_mod.summary(), "off");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().claude_mod.summary(), "on");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().claude_mod.on);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // question chime: on
    { let s = draw(&mut a); assert!(s.contains("QUESTIONS") && s.contains("Question chime"), "{s}"); }
    assert!(a.svc.settings().claude_mod.chime);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // question timer: off until you turn it on
    assert!(!a.svc.settings().claude_mod.timer);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().claude_mod.timer);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // answer within: 30s
    { let s = draw(&mut a); assert!(s.contains("‹ 30s ›"), "{s}"); }
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().claude_mod.timer_secs, 60);
    key(&mut a, KeyCode::Char('r'), KeyModifiers::NONE);
    assert_eq!(a.svc.settings().claude_mod.timer_secs, 30);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // countdown ticks
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().claude_mod.ticks);
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE); // tab: on to Integrations, JustTools first; the demo never installs or looks for it
    { let s = draw(&mut a); assert!(s.contains("Tools your agents can call") && s.contains("not installed"), "{s}"); }
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE); // not installed: opens Quick Install with it ticked
    { let s = draw(&mut a); assert!(s.contains("QUICK INSTALL") && s.contains("[x] JustTools") && s.contains(".NET 11 SDK"), "{s}"); }
    key(&mut a, KeyCode::Char('i'), KeyModifiers::NONE); // the demo installs nothing
    a.run_act(Act::Settings); // back to settings, still on the JustTools row
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // Quick install
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // auto-update: on unless you turn it off
    assert!(a.svc.settings().justtools.auto_update);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().justtools.auto_update);
    if bro_core::justpaste::supported() {
        key(&mut a, KeyCode::Down, KeyModifiers::NONE); // Smart Paste: comes with JustTools, which the demo has none of
        { let s = draw(&mut a); assert!(s.contains("Smart Paste in Explorer") && s.contains("needs JustTools") && s.contains("Ctrl+V in File Explorer"), "{s}"); }
        key(&mut a, KeyCode::Enter, KeyModifiers::NONE); // the demo never touches Explorer
        assert!(a.svc.state().justtools.paste_busy.is_none());
    }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // JustImagine: the demo has none
    { let s = draw(&mut a); assert!(s.contains("JustImagine") && s.contains("not installed"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // Bro's browser and computer setup
    { let s = draw(&mut a); assert!(s.contains("Browser and computer") && s.contains("JustBrowse and CUA"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // Quips has its own settings page
    { let s = draw(&mut a); assert!(s.contains("Manage Quips") && s.contains("local text expanders"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // on to Skills: the Skills view first
    { let s = draw(&mut a); assert!(s.contains("What your agents know how to do") && s.contains("Manage skills") && s.contains("bro-open") && !s.contains("Watch a repo"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // bro-open, on unless you turn it off
    assert!(a.svc.settings().skills.bro_open);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().skills.bro_open);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().skills.bro_open);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // the JustTools skill, moved here from Integrations
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().justtools.skill);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().justtools.skill);
    if bro_core::justwatch::supported() {
        key(&mut a, KeyCode::Down, KeyModifiers::NONE); // JustWatch skill: off until you turn it on
        assert!(!a.svc.settings().justwatch.skill);
        key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        assert!(a.svc.settings().justwatch.skill);
        key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        assert!(!a.svc.settings().justwatch.skill);
    }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // JustImagine's skills: the demo writes none
    { let s = draw(&mut a); assert!(s.contains("JustImagine skills") && s.contains("generate-images"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // keep the repos in sync: on unless you turn it off
    assert!(a.svc.settings().skills.auto_sync);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().skills.auto_sync);
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // Sounds: disabled until you turn them on
    { let s = draw(&mut a); assert!(s.contains("Sounds") && s.contains("disabled") && s.contains("provided by PeonPing"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // the packs
    { let s = draw(&mut a); assert!(s.contains("Sound packs"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // PeonPing, with its link
    { let s = draw(&mut a); assert!(s.contains("Provided by PeonPing") && s.contains("https://peonping.com"), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // bro version: the demo never looks
    { let s = draw(&mut a); assert!(s.contains("bro version") && s.contains(bro_core::self_update::CURRENT), "{s}"); }
    key(&mut a, KeyCode::Down, KeyModifiers::NONE); // check for updates: on unless you turn it off
    assert!(a.svc.settings().updates.check);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().updates.check);
    // shift+tab goes back a section to its first setting; tab wraps round from the last
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE);
    { let s = draw(&mut a); assert!(s.contains("Sound packs") && !s.contains("Check for updates"), "{s}"); }
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE);
    { let s = draw(&mut a); assert!(s.contains("Manage skills") && !s.contains("Sound packs"), "{s}"); }
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE);
    { let s = draw(&mut a); assert!(s.contains("Manage Quips") && !s.contains("Manage skills"), "{s}"); }
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE);
    { let s = draw(&mut a); assert!(s.contains("Quick install") && !s.contains("Manage skills"), "{s}"); }
    // Quips, Skills, Sounds, Updates, Remote Control, then round to Appearance
    for _ in 0..6 {
        key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    }
    { let s = draw(&mut a); assert!(s.contains("Summary screensaver"), "{s}"); }
    a.run_palette(crate::palette::Cmd::ClaudePreset("presenter".into()));
    assert_eq!(a.svc.settings().claude_env.preset, "presenter");
}

fn select_settings_row(app: &mut App, label: &str) {
    let screen = draw(app);
    let (row, column) = screen.lines().enumerate().find_map(|(row, line)| {
        line.find(label).map(|start| (row, unicode_width::UnicodeWidthStr::width(&line[..start])))
    }).expect("settings row is visible");
    app.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: column as u16, row: row as u16, modifiers: KeyModifiers::NONE });
}

#[test]
fn settings_show_a_justtools_update_its_progress_and_how_it_ended() {
    use crate::services::justtools::{Job, JobKind};
    use bro_core::justtools::{Installed, Step};
    let mut a = app(false);
    a.run_act(Act::Settings);
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Remote Control
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Updates
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Sounds
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Skills
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Quips
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Integrations
    let _ = draw(&mut a);
    a.svc.update(|st| {
        st.justtools.installed = Some(Installed { bin: std::env::temp_dir(), version: Some("2.8.0".into()) });
        st.justtools.latest = Some("2.9.0".into());
    });
    let s = draw(&mut a);
    assert!(s.contains("2.8.0 → 2.9.0") && s.contains("enter updates"), "{s}");
    a.svc.update(|st| st.justtools.job = Some(Job { kind: JobKind::Update, step: Step::Download, started: Instant::now() }));
    let s = draw(&mut a);
    assert!(s.contains("updating") && s.contains("2 of 5 · downloading the release · 0s"), "{s}");
    a.svc.update(|st| {
        st.justtools.job = None;
        st.justtools.error = Some("the JustTools installer failed: Checksum verification failed".into());
    });
    let s = draw(&mut a);
    assert!(s.contains("✗ the JustTools installer failed: Checksum verification failed · enter tries"), "{s}");
    a.svc.update(|st| {
        st.justtools.error = None;
        st.justtools.installed.as_mut().unwrap().version = Some("2.9.0".into());
        st.justtools.done = Some("updated 2.8.0 → 2.9.0".into());
    });
    let s = draw(&mut a);
    assert!(s.contains("✓ updated 2.8.0 → 2.9.0") && s.contains("the newest release · enter checks again"), "{s}");
}

#[test]
fn settings_say_smart_paste_leaves_file_copies_to_windows_unless_filters_are_on() {
    if !bro_core::justpaste::supported() {
        return;
    }
    use bro_core::justpaste::Status;
    use bro_core::justtools::Installed;
    let mut a = app(false);
    a.run_act(Act::Settings);
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Remote Control
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Updates
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Sounds
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Skills
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Quips
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Integrations
    for _ in 0..3 {
        key(&mut a, KeyCode::Down, KeyModifiers::NONE); // on to Smart Paste
    }
    let _ = draw(&mut a);
    let on = Status { running: true, at_sign_in: true, paused: false, filters: false };
    a.svc.update(|st| {
        (st.justtools.checked, st.justtools.checking) = (true, false);
        st.justtools.installed = Some(Installed { bin: std::env::temp_dir(), version: Some("2.8.0".into()) });
        st.justtools.paste = Some(on);
    });
    let s = draw(&mut a);
    assert!(s.contains("Smart Paste in Explorer") && s.contains("normal Windows way"), "{s}");
    a.svc.update(|st| st.justtools.paste = Some(Status { filters: true, at_sign_in: false, ..on }));
    let s = draw(&mut a);
    assert!(s.contains("copy filters are on: JustPaste") && s.contains("won't start at sign-in"), "{s}");
    a.svc.update(|st| st.justtools.paste_busy = Some(Instant::now()));
    assert!(draw(&mut a).contains("switching"));
}

#[test]
fn settings_show_justimagine_behind_github_and_where_it_runs() {
    use bro_core::justimagine::{Behind, Installed};
    let mut a = app(false);
    a.run_act(Act::Settings);
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Remote Control
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Updates
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Sounds
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Skills
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Quips
    key(&mut a, KeyCode::BackTab, KeyModifiers::NONE); // Integrations
    let _ = draw(&mut a);
    let sha = "0a50ae7c5f0e7c2b1d1e9f8a7b6c5d4e3f2a1b0c";
    a.svc.update(|st| {
        st.justimagine.installed = Some(Installed { dir: Some(std::env::temp_dir()), version: Some("0.1.0".into()), commit: Some(sha.into()), url: Some("http://127.0.0.1:8793".into()) });
        st.justimagine.behind = Some(Behind { commits: 3, latest: Some("b".repeat(40)) });
    });
    let s = draw(&mut a);
    assert!(s.contains("+3 new commits") && s.contains("0.1.0 · 0a50ae7 is behind GitHub"), "{s}");
    assert!(s.contains("open at http://127.0.0.1:8793"), "{s}");
    a.svc.update(|st| {
        st.justimagine.behind = Some(Behind { commits: 0, latest: None });
        st.justimagine.installed.as_mut().unwrap().url = None;
    });
    let s = draw(&mut a);
    assert!(s.contains("up to date with GitHub") && s.contains("service isn't answering"), "{s}");
}

#[test]
fn caveman_from_palette_and_toggle() {
    use bro_core::caveman::Level;
    let mut a = app(false);
    a.run_palette(crate::palette::Cmd::Caveman(Some(Level::Ultracave)));
    assert_eq!(a.svc.settings().caveman.active(), Some(Level::Ultracave));
    a.run_act(Act::ToggleCaveman);
    assert_eq!(a.svc.settings().caveman.active(), None);
    a.run_act(Act::ToggleCaveman);
    assert_eq!(a.svc.settings().caveman.active(), Some(Level::Ultracave), "the toggle brings back the last level");
    a.open_palette("caveman");
    let screen = draw(&mut a);
    assert!(screen.contains("caveman mode ultracave · current"), "{screen}");
}

#[test]
fn sidebar_gear_opens_settings() {
    let mut a = app(false);
    draw(&mut a);
    let gear = a.side_hits.iter().find_map(|(r, hit)| matches!(hit, SideHit::Settings).then_some(*r)).expect("gear in the sidebar");
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: gear.x + 1, row: gear.y, modifiers: KeyModifiers::NONE });
    let id = a.focused().expect("settings pane");
    assert_eq!(a.panes[&id].view(), Some("settings"));
}

#[test]
fn painted_themes_recolour_the_whole_window() {
    let mut a = app(true);
    // every theme that paints its own background, the VS Code favourites included
    for name in crate::theme::builtin_names().into_iter().filter(|n| crate::theme::get(n).painted()) {
        a.set_theme(&name, false);
        let s = shot(&mut a, &format!("theme-{name}"));
        assert!(s.contains("bro"), "{name}");
    }
    a.set_theme("tokyo-night", false);
    a.open_palette("theme ");
    let s = shot(&mut a, "theme-picker");
    assert!(s.contains("github-dark") && s.contains("paper · light"), "{s}");
}

#[test]
fn rain_falls_everywhere_or_only_in_working_sessions() {
    use crate::skin::Backdrop;
    use bro_core::config::RainMode;
    let mut a = app(true);
    let set = |a: &mut App, m: RainMode| {
        let mut s = a.svc.settings();
        s.rain = m;
        a.svc.save_settings(s);
    };
    let area = ratatui::layout::Rect::new(0, 0, W, H);
    let _ = draw(&mut a);
    assert_eq!(a.backdrops(area), vec![(area, Backdrop::None, vec![])], "off: the theme decides");
    set(&mut a, RainMode::Everywhere);
    assert_eq!(a.backdrops(area), vec![(area, Backdrop::Rain, vec![])]);
    // working: rain everywhere but the sessions that are resting (the demo has one working, the others not)
    set(&mut a, RainMode::Working);
    let working = a.working_rects();
    assert!(!working.is_empty() && working.len() < a.inner.len(), "{} of {}", working.len(), a.inner.len());
    let bds = a.backdrops(area);
    let (r, b, skip) = &bds[0];
    assert_eq!((*r, *b), (area, Backdrop::Rain));
    assert_eq!(skip.len(), a.inner.len() - working.len(), "every resting session is kept clear");
    assert!(skip.iter().all(|s| working.iter().all(|w| !s.intersects(*w))), "no working session is kept clear");
    assert_eq!(bds.last(), Some(&(area, Backdrop::None, vec![])));
    let s = shot(&mut a, "rain-working");
    assert!(s.contains("wire the launcher"), "{s}");
    // the digital-rain theme's own rain follows the same rule
    a.set_theme("digital-rain", false);
    assert_eq!(a.backdrops(area).last(), Some(&(area, Backdrop::None, vec![])));
    set(&mut a, RainMode::Off);
    assert_eq!(a.backdrops(area), vec![(area, Backdrop::Rain, vec![])]);
}

#[test]
fn font_row_only_where_the_terminal_can_switch_and_steps_through_fonts() {
    let mut a = app(false);
    a.run_act(Act::Settings);
    assert!(!draw(&mut a).contains("terminal's own"), "no font choice outside the fork's window");
    crate::fonts::TEST_APP_WINDOW.with(|w| w.set(true));
    let screen = draw(&mut a);
    assert!(screen.contains("Font") && screen.contains("terminal's own"), "{screen}");
    select_settings_row(&mut a, "Font");
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().font.as_deref(), Some("jetbrains-mono"));
    key(&mut a, KeyCode::Left, KeyModifiers::NONE);
    key(&mut a, KeyCode::Left, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().font.as_deref(), Some("press-start-2p"), "wraps round to the wildest");
    let screen = draw(&mut a);
    assert!(screen.contains("8-bit arcade"), "{screen}");
}

#[test]
fn back_and_forward_step_through_viewed_sessions_keeping_full_screen_tiles_and_the_new_session_screen() {
    let mut a = app(true);
    let leaves = |root: &Node| {
        let mut out = vec![];
        root.leaves(&mut out);
        out
    };
    let ids: Vec<PaneId> = a.tabs.iter().flat_map(|t| leaves(&t.root)).collect();
    assert!(ids.len() >= 3);
    let nav = |a: &mut App, back: bool| {
        a.handle(Event::Navigate(back));
        a.after_events();
    };
    for &id in &ids[..3] {
        a.go_session(id);
        a.after_events();
    }
    nav(&mut a, true);
    assert_eq!(a.focused(), Some(ids[1]));
    nav(&mut a, true);
    assert_eq!(a.focused(), Some(ids[0]));
    nav(&mut a, false);
    assert_eq!(a.focused(), Some(ids[1]));

    // the new-session screen is a stop too; leaving it by starting something keeps it in history
    a.open_launcher(None, Place::Tab);
    a.after_events();
    a.overlay = Overlay::None;
    a.go_session(ids[2]);
    a.after_events();
    nav(&mut a, true);
    assert!(matches!(a.overlay, Overlay::Launcher(_)), "back to the new-session screen");
    nav(&mut a, true);
    assert!(!a.overlay.is_open());
    assert_eq!(a.focused(), Some(ids[1]));
    nav(&mut a, false);
    nav(&mut a, false);
    assert_eq!(a.focused(), Some(ids[2]));

    // a zoomed split stays zoomed on the session you step to
    if let Some(split) = a.tabs.iter().position(|t| !matches!(t.root, Node::Leaf(_))) {
        let (first, second) = (leaves(&a.tabs[split].root)[0], leaves(&a.tabs[split].root)[1]);
        a.go_session(first);
        a.after_events();
        a.go_session(second);
        a.tabs[a.cur].zoom = true;
        a.after_events();
        nav(&mut a, true);
        assert_eq!(a.focused(), Some(first));
        assert!(a.tabs[a.cur].zoom, "full screen stays full screen");
    }

    // full-screen tiles stay full screen; plain tiles stay tiled and step through tiled sessions only
    a.run_act(Act::TileAll);
    let tiled = a.stack.clone();
    a.go_session(tiled[0]);
    a.after_events();
    a.go_session(tiled[1]);
    a.after_events();
    a.stack_zoom = true;
    nav(&mut a, true);
    assert_eq!(a.focused(), Some(tiled[0]));
    assert!(a.stacked() && a.stack_zoom);
    a.stack_zoom = false;
    nav(&mut a, false);
    assert_eq!(a.focused(), Some(tiled[1]));
    assert!(a.stacked() && !a.stack_zoom);

    // a preview open on top closes first
    a.overlay = Overlay::Help(crate::help::Help::default());
    nav(&mut a, true);
    assert!(!a.overlay.is_open());
    assert_eq!(a.focused(), Some(tiled[1]));
}

#[test]
fn quick_install_ticks_the_missing_recommended_tools_and_toggles_them() {
    let mut a = app(true);
    a.run_act(Act::QuickInstall);
    let id = a.focused().expect("quick install pane");
    assert_eq!(a.panes[&id].view(), Some("quick-install"));
    let s = draw(&mut a);
    // the demo has nothing installed: the recommended tools start ticked, the rest don't
    assert!(s.contains("[x] JustTools") && s.contains("[x] Node.js LTS") && s.contains("[ ] .NET 9 SDK") && s.contains("[ ] Python 3"), "{s}");
    assert!(s.contains("Install 6 · JustTools, Git, Node.js LTS, Bun, Claude Code, Codex CLI"), "{s}");
    key(&mut a, KeyCode::Char(' '), KeyModifiers::NONE); // untick JustTools
    key(&mut a, KeyCode::Char('n'), KeyModifiers::NONE); // none
    assert!(draw(&mut a).contains("nothing ticked to install"));
    key(&mut a, KeyCode::Char('a'), KeyModifiers::NONE); // every missing tool
    let s = shot(&mut a, "quick_install");
    let every = bro_core::quick_install::Tool::here().len();
    assert!(s.contains("[x] .NET 11 SDK") && s.contains(&format!("Install {every}")), "{s}");
    assert_eq!(s.contains("[x] JustWatch"), bro_core::justwatch::supported(), "JustWatch is listed on Windows only: {s}");
    key(&mut a, KeyCode::Char('i'), KeyModifiers::NONE); // the demo installs nothing
    assert_eq!(a.focused(), Some(id), "no install tab in the demo");
}

#[cfg(windows)]
#[test]
#[ignore = "spawns local processes in ConPTY; no accounts or network"]
fn closing_a_session_ends_the_background_processes_it_started() {
    use crate::panes::term::{Spawn, Term};
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let alive = |pid: u32| unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == STILL_ACTIVE as u32
    };
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    let survivor = a.focused().unwrap();
    let mut meta = a.panes[&survivor].as_term_ref().unwrap().meta.clone();
    meta.sid = uuid::Uuid::new_v4().to_string();
    meta.cwd = dir.path().to_path_buf();
    meta.harness = None;
    meta.route_id = None;
    meta.cleanup.clear();
    // like an agent starting a dev server or MCP server with its own hidden console
    let marker = dir.path().join("server.pid");
    let ps = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let script = format!(
        "$p = Start-Process '{}' -ArgumentList '-NoProfile','-Command','Start-Sleep 120' -WindowStyle Hidden -PassThru; Set-Content -Path '{}' -Value $p.Id; Start-Sleep 120",
        ps.display(),
        marker.display()
    );
    let spawn = Spawn { program: ps.to_string_lossy().into_owned(), args: vec!["-NoLogo".into(), "-NoProfile".into(), "-Command".into(), script], ..Spawn::default() };
    let id = a.new_tab(Box::new(Term::new(meta, spawn, a.svc.clone())));
    a.start_now(id);
    let deadline = Instant::now() + Duration::from_secs(30);
    let server: u32 = loop {
        if let Some(pid) = std::fs::read_to_string(&marker).ok().and_then(|s| s.trim().parse().ok()) {
            break pid;
        }
        assert!(Instant::now() < deadline, "the background process never started");
        a.handle(Event::Tick);
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(alive(server));
    a.close(id);
    std::thread::sleep(Duration::from_millis(500));
    let left = alive(server);
    a.shutdown();
    assert!(!left, "the session's background process outlived the session");
}

#[test]
fn prefix_w_starts_a_watchdog_with_milestones_and_shows_its_status() {
    use super::overlays::Overlay;
    let mut a = app(true);
    a.side_focus = false;
    let id = a.focused().expect("a demo session");
    let sid = a.panes[&id].as_term_ref().unwrap().meta.sid.clone();
    key(&mut a, KeyCode::Char(' '), KeyModifiers::CONTROL);
    assert!(draw(&mut a).contains("Watchdog") && a.menu.hits.iter().any(|(_, act)| *act == Act::Watchdog), "the armed prefix offers it");
    key(&mut a, KeyCode::Char('w'), KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::Watchdog(_)));
    let s = shot(&mut a, "watchdog-setup");
    assert!(s.contains("MILESTONES") && s.contains("Start watchdog") && s.contains("Second opinions"), "{s}");
    for c in "Offline sync: queued writes retry with backoff, tests cover it".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    a.paste("- Settings redesign in the new theme system\n- Docs for both");
    shot(&mut a, "watchdog-milestones");
    key(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(!a.overlay.is_open());
    let dog = a.svc.watchdog(&sid).expect("started");
    assert_eq!(dog.plan.milestones.iter().map(|m| m.title.as_str()).collect::<Vec<_>>(), ["Offline sync: queued writes retry with backoff, tests cover it", "Settings redesign in the new theme system", "Docs for both"]);
    assert!(draw(&mut a).contains("watchdog 0/3"), "the header says it's on");
    key(&mut a, KeyCode::Char(' '), KeyModifiers::CONTROL);
    key(&mut a, KeyCode::Char('w'), KeyModifiers::NONE);
    let s = shot(&mut a, "watchdog-status");
    assert!(s.contains("watching") && s.contains("Offline sync") && s.contains("Wake now") && s.contains("None yet"), "{s}");
    key(&mut a, KeyCode::Char('s'), KeyModifiers::NONE);
    assert!(draw(&mut a).contains("press s again"));
    key(&mut a, KeyCode::Char('s'), KeyModifiers::NONE);
    assert!(a.svc.watchdog(&sid).is_none());
    assert!(!a.overlay.is_open());
}

#[test]
fn closing_a_watched_session_ends_its_watchdog() {
    let mut a = app(true);
    let id = a.focused().expect("a demo session");
    let sid = a.panes[&id].as_term_ref().unwrap().meta.sid.clone();
    a.svc.watchdog_start(&sid, bro_bridge::WatchdogPlan::default()).unwrap();
    assert!(a.svc.watchdog(&sid).is_some());
    a.close(id);
    assert!(a.svc.watchdog(&sid).is_none());
}

fn orchestrator_spec(h: bro_core::Harness) -> bro_core::launch::LaunchSpec {
    bro_core::launch::LaunchSpec {
        harness: h,
        profile_id: None,
        provider_id: None,
        model: None,
        cwd: bro_core::orchestrator::workspace(),
        resume: None,
        permission: bro_core::launch::Permission::Skip,
        browser: bro_core::browser::BrowserMode::Off,
        extra_args: vec![],
        orchestrator: true,
        studio: None,
    }
}

/// An orchestrator launch finished building (its program doesn't exist: the pane shows why).
fn land_orchestrator(a: &mut App) {
    let cmd = bro_core::launch::CommandSpec { program: "definitely-not-a-program-xyz".into(), label: "orchestrator · claude · local".into(), cwd: bro_core::orchestrator::workspace(), ..Default::default() };
    a.launched(crate::services::Launched { spec: orchestrator_spec(bro_core::Harness::Claude), place: Place::SplitRight, reply: None, trust_folder: false, name: None, remember: true, result: Ok(cmd), route_id: None, note: None, into: None });
}

fn land_project_orchestrator(a: &mut App, cwd: std::path::PathBuf) -> PaneId {
    let spec = bro_core::launch::LaunchSpec { cwd: cwd.clone(), model: Some("project-model".into()), ..orchestrator_spec(bro_core::Harness::Codex) };
    let cmd = bro_core::launch::CommandSpec { program: "definitely-not-a-program-xyz".into(), label: "orchestrator · codex · project-model".into(), cwd: cwd.clone(), ..Default::default() };
    a.launched(crate::services::Launched { spec, place: Place::Tab, reply: None, trust_folder: false, name: None, remember: true, result: Ok(cmd), route_id: None, note: None, into: None });
    a.orchestrator_for(&cwd).unwrap()
}

#[test]
fn project_orchestrators_belong_to_their_projects_and_share_one_tab() {
    use super::project_tabs::StripTab;
    let tmp = tempfile::tempdir().unwrap();
    let first = tmp.path().join("first");
    let second = tmp.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    let mut a = app(true);
    land_orchestrator(&mut a);
    let global = a.orchestrator_for(&bro_core::orchestrator::workspace()).unwrap();
    let first_id = land_project_orchestrator(&mut a, first.clone());
    let second_id = land_project_orchestrator(&mut a, second.clone());
    assert_eq!(a.orchestrator_panes().len(), 3);
    let first_key = a.svc.project_for(&first).key;
    let second_key = a.svc.project_for(&second).key;
    let tabs = a.project_tabs();
    assert_eq!(tabs.iter().find(|p| p.key == first_key).unwrap().live, 1, "a coordinator alone keeps its project visible");
    a.show_tab(StripTab::Project(first_key.clone()));
    assert_eq!(a.stack, vec![first_id]);
    assert_eq!(a.showing_tab(), Some(StripTab::Project(first_key.clone())));
    assert_eq!(a.current_project(), Some(first.clone()));
    a.show_tab(StripTab::Orchestrator);
    assert_eq!(a.showing_tab(), Some(StripTab::Orchestrator));
    assert_eq!(a.stack.len(), 3);
    assert!([global, first_id, second_id].iter().all(|id| a.stack.contains(id)));
    assert!(a.orchestrator_column(a.body).is_none(), "coordinators have equal space in their shared view");
    a.minimize_pane(first_id);
    a.show_tab(StripTab::Orchestrator);
    assert!(a.stack.contains(&first_id), "the tab reveals every coordinator");
    a.show_tab(StripTab::Project(second_key));
    assert_eq!(a.stack, vec![second_id]);
    let before = a.panes.len();
    a.launch_spec(bro_core::launch::LaunchSpec { cwd: first.clone(), ..orchestrator_spec(bro_core::Harness::Claude) }, Place::Tab);
    assert_eq!(a.focused(), Some(first_id));
    assert_eq!(a.panes.len(), before, "reusing a project never changes its running model");
    assert_eq!(a.panes[&first_id].as_term_ref().unwrap().meta.model.as_deref(), Some("project-model"));
    a.close_project_now(first.clone());
    assert!(a.orchestrator_for(&first).is_none());
    assert_eq!(a.orchestrator_for(&second), Some(second_id));
    assert_eq!(a.orchestrator_for(&bro_core::orchestrator::workspace()), Some(global));
    shot(&mut a, "project-orchestrators");
}

#[test]
fn project_orchestrators_inherit_the_source_model_and_launch_options() {
    let mut a = app(true);
    land_orchestrator(&mut a);
    let source = a.orchestrator_pane().unwrap();
    let term = a.panes.get_mut(&source).unwrap().as_term().unwrap();
    let mut config = term.launch_spec.clone().unwrap();
    config.harness = bro_core::Harness::Pi;
    config.profile_id = Some("pi:team".into());
    config.provider_id = Some("provider".into());
    config.model = Some("same-model".into());
    config.permission = bro_core::launch::Permission::Auto;
    config.browser = bro_core::browser::BrowserMode::Chrome;
    config.extra_args = vec!["--verbose".into()];
    config.resume = Some(bro_core::launch::Resume { session_id: "old-chat".into(), fork: false });
    term.launch_spec = Some(config.clone());
    let sid = term.meta.sid.clone();
    let cwd = std::env::temp_dir().join("new-project");
    let inherited = a.inherited_orchestrator_spec(&sid, cwd.clone()).unwrap();
    assert_eq!(inherited.harness, config.harness);
    assert_eq!((inherited.profile_id, inherited.provider_id, inherited.model), (config.profile_id, config.provider_id, config.model));
    assert_eq!((inherited.permission, inherited.browser, inherited.extra_args), (config.permission, config.browser, config.extra_args));
    assert_eq!(inherited.cwd, cwd);
    assert!(inherited.resume.is_none() && inherited.orchestrator);
    a.panes.get_mut(&source).unwrap().as_term().unwrap().meta.model = Some("changed-in-session".into());
    assert_eq!(a.inherited_orchestrator_spec(&sid, std::env::temp_dir()).unwrap().model.as_deref(), Some("changed-in-session"));
    assert!(a.inherited_orchestrator_spec("missing", std::env::temp_dir()).is_none());
    let worker = a.live_infos().into_iter().find(|l| !l.orchestrator).unwrap().pane;
    let sid = a.panes[&worker].as_term_ref().unwrap().meta.sid.clone();
    assert!(a.inherited_orchestrator_spec(&sid, std::env::temp_dir()).is_none());
}

#[test]
fn project_orchestrators_can_start_independently_while_duplicates_wait() {
    let mut a = app(true);
    let first = std::env::temp_dir().join("first-orchestrator");
    let second = std::env::temp_dir().join("second-orchestrator");
    for cwd in [&first, &second, &first] {
        a.launch_spec(bro_core::launch::LaunchSpec { cwd: cwd.clone(), ..orchestrator_spec(bro_core::Harness::Claude) }, Place::Tab);
    }
    assert_eq!(a.orchestrator_pending.len(), 2);
    assert!(a.orchestrator_starting(&first) && a.orchestrator_starting(&second));
    assert!(a.toasts.latest().unwrap().text.contains("already starting"));
}

#[test]
fn the_orchestrator_is_one_gold_session_pinned_atop_the_sidebar() {
    let mut a = app(true);
    let before = a.panes.len();
    let project_before = a.current_project();
    land_orchestrator(&mut a);
    let boss = a.orchestrator_pane().expect("an orchestrator");
    assert_eq!(a.panes.len(), before + 1);
    let t = a.panes[&boss].as_term_ref().unwrap();
    assert!(t.meta.orchestrator);
    assert_eq!(t.meta.project.key, crate::panes::term::ORCHESTRATOR_KEY);
    assert!(a.recents[0].orchestrator, "remembered as an orchestrator combo");
    assert_eq!(a.tabs.iter().filter(|t| t.root.contains(boss)).count(), 1);
    assert!(!a.tabs.iter().any(|t| t.root.contains(boss) && t.root.leaf_ids().len() > 1), "its own session, never a split");

    // pinned: first row, first in the numbering, outside every project
    let rows = a.rows();
    assert!(matches!(&rows[0], crate::sidebar::Row::Live { info, n: Some(1) } if info.pane == boss && info.orchestrator), "{rows:?}");
    assert!(matches!(&rows[1], crate::sidebar::Row::Project { .. }));
    assert_eq!(crate::sidebar::live_order(&a.live_infos(), &a.past_infos(), &a.open_infos())[0], boss);
    // focusing it doesn't make it the project new sessions start in
    a.focus_pane(boss);
    a.follow_focus();
    assert_eq!(a.current_project(), project_before);

    let s = shot(&mut a, "orchestrator");
    let side: String = s.lines().take(6).collect::<Vec<_>>().join("\n");
    assert!(side.contains("★ orchestrator"), "pinned on top\n{s}");
    assert!(s.contains('╔') && s.contains('╝'), "the gold window has a double frame\n{s}");

    // only ever one: launching again goes to it, a second build that lands is ended
    a.focus_pane(*a.live_infos().iter().map(|l| l.pane).filter(|p| *p != boss).collect::<Vec<_>>().first().unwrap());
    a.launch_spec(orchestrator_spec(bro_core::Harness::Codex), Place::Tab);
    assert_eq!(a.focused(), Some(boss));
    assert!(a.toasts.latest().unwrap().text.contains("already running"));
    land_orchestrator(&mut a);
    assert_eq!(a.panes.values().filter(|p| p.as_term_ref().is_some_and(|t| t.meta.orchestrator)).count(), 1);
    assert_eq!(a.panes.len(), before + 1);

    // alt+O goes to it too
    a.overlay = Overlay::None;
    a.show_tab(super::project_tabs::StripTab::Orchestrator);
    assert_eq!(a.focused(), Some(boss));
    assert!(!a.overlay.is_open());
}

#[test]
fn the_orchestrator_tiles_minimizes_and_survives_closing_a_project() {
    let mut a = app(true);
    land_orchestrator(&mut a);
    let boss = a.orchestrator_pane().unwrap();
    a.toggle_tiles();
    assert!(a.tile_all);
    assert_eq!(a.stack.first(), Some(&boss), "first in the grid, like in the sidebar");
    let s = shot(&mut a, "orchestrator-tiled");
    assert!(s.contains("★ orchestrator"), "{s}");
    // a full-height column on the right; every other session tiles to its left
    let body = a.body;
    let col = a.outer.iter().find(|(id, _)| *id == boss).map(|(_, r)| *r).unwrap();
    assert_eq!((col.right(), col.y, col.height), (body.right(), body.y, body.height), "{col:?} in {body:?}");
    assert!(col.width >= body.width / 4 && col.width <= body.width / 2, "{col:?}");
    for (id, r) in a.outer.iter().filter(|(id, _)| *id != boss) {
        assert!(r.right() <= col.x, "pane {id} {r:?} overlaps the column {col:?}");
    }
    assert!(a.outer.len() > 2);
    // minimized and restored like any other session
    a.minimize_pane(boss);
    assert!(!a.stack.contains(&boss));
    assert!(a.rows().iter().any(|r| matches!(r, crate::sidebar::Row::Live { info, .. } if info.pane == boss)), "still pinned in the sidebar");
    a.focus_pane(boss);
    assert!(a.stack.contains(&boss) && a.focused() == Some(boss));

    // closing a project closes its sessions, never the orchestrator
    let root = a.open_projects.roots.first().cloned().unwrap();
    a.close_project_now(root);
    assert_eq!(a.orchestrator_pane(), Some(boss));
}

#[test]
fn the_orchestrator_tab_in_the_launcher() {
    let mut a = app(true);
    a.run_act(Act::Orchestrator);
    let Overlay::Launcher(l) = &a.overlay else { panic!("the launcher on the orchestrator tab") };
    assert!(l.orchestrator);
    let spec = l.spec().expect("something to start");
    assert!(spec.orchestrator);
    let s = shot(&mut a, "launcher-orchestrator");
    assert!(s.contains("★ orchestrator") && s.contains("runs on") && s.contains("Start it on"), "{s}");
    assert!(s.contains("Orchestrator alt+g"), "the root Orchestrator can be selected explicitly\n{s}");
    let starting_spec = spec.clone();
    // enter starts it as its own session
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.overlay.is_open());
    assert!(!a.orchestrator_pending.is_empty());
    // a second start while the first builds waits for it
    a.launch_spec(starting_spec, Place::Tab);
    assert!(a.toasts.latest().unwrap().text.contains("already starting"));
}

#[test]
fn the_orchestrator_stays_on_top_while_the_sidebar_scrolls() {
    let mut a = app(true);
    land_orchestrator(&mut a);
    let boss = a.orchestrator_pane().unwrap();
    let small = |a: &mut App| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, 22)).expect("backend");
        term.draw(|f| a.draw(f)).expect("draw");
        testkit::dump(term.backend().buffer())
    };
    // browse to the last row: the list scrolls, the orchestrator doesn't
    a.side_focus = true;
    a.side_sel = a.rows().len() - 1;
    let s = small(&mut a);
    assert!(a.side_scroll > 1, "the list overflows 22 rows and scrolls");
    let nav_bottom = a.side_hits.iter().find_map(|(r, hit)| {
        matches!(hit, SideHit::Scope(super::project_tabs::StripTab::All)).then_some(r.bottom())
    }).expect("All sessions stays above the project list");
    let top: Vec<&str> = s.lines().skip(nav_bottom as usize).take(2).collect();
    assert!(top[0].contains("★ orchestrator"), "first session below the pinned navigation\n{s}");
    assert!(top[1].contains('╌'), "a hairline under it\n{s}");
    assert!(s.contains("dotfiles"), "the selection scrolled into view\n{s}");
    // its row still clicks through to it after scrolling
    let x = top[0].find("orchestrator").unwrap() as u16;
    a.side_focus = false;
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x.min(20), row: nav_bottom, modifiers: KeyModifiers::NONE });
    assert_eq!(a.focused(), Some(boss));
    assert!(!a.overlay.is_open());
    // the wheel can't scroll it away either
    for _ in 0..30 {
        a.mouse(MouseEvent { kind: MouseEventKind::ScrollUp, column: 5, row: 10, modifiers: KeyModifiers::NONE });
    }
    let s = small(&mut a);
    assert!(s.lines().nth(nav_bottom as usize).unwrap().contains("★ orchestrator"), "{s}");
}

/// One test owns `~/.bro/v2-orchestrator.json` (in the test BRO_DIR): tests run in parallel.
#[test]
fn a_running_orchestrator_comes_back_when_bro_reopens() {
    use crate::orchestrator_state as state;
    testkit::isolate();
    state::clear();
    let bro = || {
        let (tx, rx) = std::sync::mpsc::channel();
        std::mem::forget(rx);
        App::new(Services::offline(fallback_settings(), tx.clone()), tx, Opts { demo: false, fixed_demo: true, load_recents: true })
    };
    let spec = bro_core::launch::LaunchSpec {
        profile_id: Some("codex:team".into()),
        model: Some("gpt-5.2".into()),
        permission: bro_core::launch::Permission::Auto,
        browser: bro_core::browser::BrowserMode::Edge,
        ..orchestrator_spec(bro_core::Harness::Codex)
    };
    let land = |a: &mut App, spec: &bro_core::launch::LaunchSpec, result: Result<bro_core::launch::CommandSpec, String>| {
        a.launched(crate::services::Launched { spec: spec.clone(), place: Place::Tab, reply: None, trust_folder: false, name: None, remember: false, result, route_id: None, note: None, into: None });
    };
    let cmd = || Ok(bro_core::launch::CommandSpec { program: "definitely-not-a-program-xyz".into(), label: "orchestrator · codex · team · gpt-5.2".into(), cwd: bro_core::orchestrator::workspace(), ..Default::default() });

    // nothing saved: a fresh bro starts without one
    let mut a = bro();
    a.restore_orchestrator();
    assert!(a.orchestrator_pending.is_empty());

    // it runs: saved with its params; quitting bro keeps them
    land(&mut a, &spec, cmd());
    let saved = state::load().expect("saved while it runs");
    assert_eq!((saved.harness, saved.profile_id.as_deref(), saved.model.as_deref(), saved.permission, saved.browser), (spec.harness, Some("codex:team"), Some("gpt-5.2"), spec.permission, spec.browser));
    a.shutdown();
    assert!(state::load().is_some(), "quitting bro isn't closing the orchestrator");

    // the next bro (a reopen, or another instance) starts it the same way
    let mut b = bro();
    b.restore_orchestrator();
    assert!(!b.orchestrator_pending.is_empty(), "relaunching");
    assert!(b.toasts.latest().unwrap().text.contains("orchestrator · codex · team · gpt-5.2"), "{:?}", b.toasts.latest());

    // a plain session never counts
    let plain = bro_core::launch::LaunchSpec { orchestrator: false, ..spec.clone() };
    state::save(&plain);
    assert!(state::load().is_none());

    // you close it: forgotten
    land(&mut b, &spec, cmd());
    assert!(state::load().is_some());
    let id = b.orchestrator_pane().unwrap();
    b.close(id);
    assert!(state::load().is_none(), "closed by you: the next bro starts without it");

    // it can't start any more (login gone…): forgotten too, so bro doesn't fail on every start
    state::save(&spec);
    land(&mut b, &spec, Err("unknown profile \"codex:team\"".into()));
    assert!(state::load().is_none());

    // Every scope survives independently, and an older singleton file migrates to the root Orchestrator.
    let first = bro_core::launch::LaunchSpec { cwd: std::env::temp_dir().join("saved-first"), ..spec.clone() };
    let second = bro_core::launch::LaunchSpec { cwd: std::env::temp_dir().join("saved-second"), ..spec.clone() };
    state::save(&spec);
    state::save(&first);
    state::save(&second);
    state::save(&first);
    assert_eq!(state::load_all().len(), 3, "saving twice updates one project");
    state::forget(&first.cwd);
    let saved = state::load_all();
    assert_eq!(saved.len(), 2);
    assert!(saved.iter().any(|s| s.cwd == second.cwd));
    assert!(saved.iter().any(|s| bro_core::orchestrator::is_global(&s.cwd)));
    let mut next = bro();
    next.restore_orchestrator();
    assert!(next.orchestrator_starting(&spec.cwd) && next.orchestrator_starting(&second.cwd));
    let legacy = crate::orchestrator_state::Saved { spec: first, at: 1 };
    std::fs::write(state::path(), serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(state::load_all().len(), 1);
    assert!(bro_core::orchestrator::is_global(&state::load().unwrap().cwd));
    state::clear();
}

/// Every signed-in login's usage, as (5h used %, week used %).
fn set_usage(a: &mut App, used: &[(&str, f32, f32)]) {
    a.svc.update(|st| {
        for (id, h5, wk) in used {
            let e = st.usage.entry(id.to_string()).or_default();
            let mut u = e.usage.clone().unwrap_or_default();
            let now = crate::util::now_secs();
            u.five_hour = Some(bro_core::usage::Window { used_pct: *h5, resets_at: Some(now + 3_600), window_mins: Some(300) });
            u.weekly = Some(bro_core::usage::Window { used_pct: *wk, resets_at: Some(now + 3 * 86_400), window_mins: Some(10_080) });
            e.usage = Some(u);
            e.error = None;
        }
    });
}

fn signed_in(a: &App) -> Vec<String> {
    a.svc.state().profiles.ready().unwrap().iter().filter(|p| p.authenticated && (p.is_claude() || p.is_codex())).map(|p| p.id.clone()).collect()
}

#[test]
fn the_launcher_reads_the_tighter_window_like_the_sidebar() {
    let mut a = app(true);
    let claude = signed_in(&a).into_iter().find(|p| p.starts_with("claude:")).unwrap();
    // a fresh 5h window, but nothing left this week: out, not 100%
    set_usage(&mut a, &[(&claude, 0.0, 100.0)]);
    let d = overlays::launcher_data(&a);
    assert_eq!(d.usage.get(&claude).copied(), Some(100.0), "used % of the binding window");
    a.open_launcher(None, Place::Tab);
    if let Overlay::Launcher(l) = &mut a.overlay {
        l.list_filter = claude.split(':').nth(1).unwrap().into();
    }
    let s = draw(&mut a);
    assert!(s.contains("0% left") && !s.contains("100% left"), "{s}");
}

#[test]
fn holding_alt_shows_when_usage_resets() {
    let mut a = app(true);
    let s = draw(&mut a);
    assert!(!s.contains("Resets @"));
    a.alt_down = Some(Instant::now() - Duration::from_secs(1));
    let s = shot(&mut a, "usage-resets");
    let foot: String = s.lines().skip_while(|l| !l.contains("usage left")).take(4).collect::<Vec<_>>().join("\n");
    assert!(foot.contains("resets") && foot.matches("Resets @ ").count() >= 2, "{foot}");
    a.alt_down = None;
    assert!(!draw(&mut a).contains("Resets @"));
}

#[test]
fn reset_times_read_short() {
    let now = crate::util::now_secs();
    let soon = crate::util::reset_time(now + 60);
    assert!(soon.ends_with("am") || soon.ends_with("pm") || soon.contains(' '), "{soon}");
    let days = crate::util::reset_time(now + 3 * 86_400);
    assert!(["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].iter().any(|d| days.starts_with(d)), "{days}");
    let later = crate::util::reset_time(now + 30 * 86_400);
    assert!(!later.contains(':'), "a date, no time: {later}");
}


#[test]
fn settings_restore_push_to_talk_key_capture_and_spoken_replies() {
    let mut a = app(true);
    a.open_view("settings");
    let id = a.focused().unwrap();
    a.panes.get_mut(&id).unwrap().as_any_mut()
        .downcast_mut::<crate::views::settings::SettingsView>().unwrap().show_voice();
    let screen = draw(&mut a);
    assert!(screen.contains("Dictate with OpenAI") && screen.contains("Push-to-talk key"), "{screen}");
    select_settings_row(&mut a, "Push-to-talk key");
    if bro_voice::Voice::can_capture_hotkey() {
        key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        assert!(a.svc.state().voice.capturing.is_some());
        key(&mut a, KeyCode::F(13), KeyModifiers::NONE);
        assert_eq!(a.svc.settings().voice.hotkey.as_deref(), Some("f13"));
        assert!(a.svc.state().voice.capturing.is_none());
        key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(a.svc.settings().voice.hotkey.as_deref(), Some("f13"));
        assert!(a.svc.state().voice.capturing.is_none());
    }
    select_settings_row(&mut a, "Replies");
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().voice.mode, "transcribe");
    key(&mut a, KeyCode::Char('r'), KeyModifiers::NONE);
    assert_eq!(a.svc.settings().voice.mode, "live");
    key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    assert!(a.svc.settings().voice.live_voice.is_some());
    key(&mut a, KeyCode::Char('r'), KeyModifiers::NONE);
    assert!(a.svc.settings().voice.live_voice.is_none());
    assert!(a.svc.state().voice.running.is_none(), "demo captures keys without starting a listener");
}

#[test]
fn voice_starts_an_orchestrator_on_the_roomiest_login_and_goes_to_it() {
    use crate::services::VoiceMsg;
    let mut a = app(true);
    let logins = signed_in(&a);
    let roomy = logins.iter().find(|p| p.starts_with("codex:")).unwrap().clone();
    let fresh_but_out = logins.iter().find(|p| p.starts_with("claude:")).unwrap().clone();
    let mut used: Vec<(&str, f32, f32)> = logins.iter().map(|p| (p.as_str(), 90.0, 90.0)).collect();
    for u in used.iter_mut() {
        if u.0 == roomy {
            *u = (u.0, 20.0, 30.0);
        }
        if u.0 == fresh_but_out {
            *u = (u.0, 0.0, 100.0);
        }
    }
    set_usage(&mut a, &used);
    assert_eq!(a.roomiest_login().as_deref(), Some(roomy.as_str()), "most left in the tighter window");
    let spec = a.voice_orchestrator_spec().unwrap();
    assert!(spec.orchestrator && spec.harness == bro_core::Harness::Codex && spec.profile_id.as_deref() == Some(roomy.as_str()));

    // the last one you launched wins over the roomiest
    a.recents.insert(0, crate::recents::Recent { harness: bro_core::Harness::Claude, profile_id: Some(fresh_but_out.clone()), provider_id: None, model: Some("opus".into()), cwd: std::env::temp_dir(), permission: bro_core::launch::Permission::Auto, browser: bro_core::browser::BrowserMode::Off, at: 1, orchestrator: true });
    let spec = a.voice_orchestrator_spec().unwrap();
    assert_eq!((spec.harness, spec.profile_id.as_deref(), spec.model.as_deref()), (bro_core::Harness::Claude, Some(fresh_but_out.as_str()), Some("opus")));

    // nothing running: speaking starts one and waits for it, keeping you where you were
    let looking = a.focused().unwrap();
    let looking_sid = a.panes[&looking].as_term_ref().unwrap().meta.sid.clone();
    a.voice_message(VoiceMsg { text: "  what is   Toast doing ".into(), focused: Some(looking_sid.clone()), tag: Some("d1".into()) });
    assert!(!a.orchestrator_pending.is_empty());
    assert!(a.toasts.latest().unwrap().text.contains("launching orchestrator"));
    assert_eq!(a.voice.queue.len(), 1);
    land_orchestrator(&mut a);
    let boss = a.orchestrator_pane().unwrap();
    a.pump_voice();
    assert_eq!(a.focused(), Some(looking), "the orchestrator opens in the background");
    assert_eq!(a.voice.queue.len(), 1, "not at its prompt yet");
    // at its prompt: typed in, marked as spoken, with the session you were looking at, then Enter
    {
        let t = a.panes.get_mut(&boss).unwrap().as_term().unwrap();
        t.meta.started -= Duration::from_secs(5);
        t.demo_activity = Some(Activity::Idle);
    }
    a.pump_voice();
    assert!(a.voice.queue.is_empty());
    term_of(&mut a, boss).flush_outbox();
    let sent = String::from_utf8_lossy(&a.panes[&boss].as_term_ref().unwrap().sent).to_string();
    assert!(sent.starts_with("[bro-request ") && sent.contains("[voice · looking at \"") && sent.contains(&format!("(sessionId {looking_sid})] what is Toast doing")), "{sent:?}");
    assert_eq!(a.voice.awaiting.len(), 1, "the live voice waits for the answer");

    // its answer goes back to be spoken
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("t.jsonl");
    let request_id = sent.split("[bro-request ").nth(1).unwrap().split_whitespace().next().unwrap();
    let reply = serde_json::json!({"type":"assistant","timestamp":"2026-10-02T10:00:00Z","message":{"id":"m1","content":[{"type":"text","text":format!("Toast is running the tests. [bro-response {request_id}]")}]}});
    std::fs::write(&transcript, format!("{reply}\n")).unwrap();
    a.voice.awaiting[0].since -= Duration::from_secs(5);
    a.panes.get_mut(&boss).unwrap().as_term().unwrap().set_insights(crate::panes::insights::Insights::from_transcript(bro_core::Harness::Claude, &transcript, None));
    a.pump_voice();
    assert!(a.voice.awaiting.is_empty(), "answered");

    // running: straight in, no launch
    a.focus_pane(boss);
    a.voice_message(VoiceMsg { text: "close Pinky".into(), focused: Some(a.panes[&boss].as_term_ref().unwrap().meta.sid.clone()), tag: None });
    term_of(&mut a, boss).flush_outbox();
    let sent = String::from_utf8_lossy(&a.panes[&boss].as_term_ref().unwrap().sent).to_string();
    assert!(sent.contains("[voice] close Pinky"), "looking at the orchestrator itself: just the words · {sent:?}");
}

#[test]
fn voice_says_so_when_the_orchestrator_cant_start() {
    use crate::services::VoiceMsg;
    let mut a = app(true);
    a.voice_message(VoiceMsg { text: "status".into(), focused: None, tag: None });
    let spec = orchestrator_spec(bro_core::Harness::Claude);
    a.launched(crate::services::Launched { spec, place: Place::Tab, reply: None, trust_folder: false, name: None, remember: false, result: Err("no login".into()), route_id: None, note: None, into: None });
    a.voice.queue[0].1 -= Duration::from_secs(2);
    a.pump_voice();
    assert!(a.voice.queue.is_empty());
    assert!(a.toasts.items.iter().any(|t| t.text.contains("orchestrator: The orchestrator couldn't start")));
}

/// A running orchestrator at its prompt (fixed activity), for the inbox tests.
fn ready_orchestrator(a: &mut App, harness: bro_core::Harness) -> PaneId {
    land_orchestrator(a);
    let boss = a.orchestrator_pane().unwrap();
    let t = a.panes.get_mut(&boss).unwrap().as_term().unwrap();
    t.meta.harness = Some(harness);
    t.meta.started -= Duration::from_secs(10);
    t.demo_activity = Some(Activity::Idle);
    boss
}

fn typed(a: &App, id: PaneId) -> String {
    String::from_utf8_lossy(&a.panes[&id].as_term_ref().unwrap().sent).to_string()
}

fn inbox_request_id(a: &App, id: PaneId) -> String {
    typed(a, id).rsplit("[bro-request ").next().unwrap().split_whitespace().next().unwrap().to_owned()
}

fn inbox_reply(a: &mut App, boss: PaneId, request_id: &str, text: &str) {
    let dir = tempfile::tempdir().unwrap();
    let transcript = dir.path().join("reply.jsonl");
    let reply = serde_json::json!({"type":"assistant","timestamp":"2026-10-30T10:00:00Z","message":{"id":uuid::Uuid::new_v4().to_string(),"content":[{"type":"text","text":format!("{text} [bro-response {request_id}]")}]}});
    std::fs::write(&transcript, format!("{reply}\n")).unwrap();
    for awaiting in &mut a.voice.awaiting { awaiting.since -= Duration::from_secs(3); }
    let t = a.panes.get_mut(&boss).unwrap().as_term().unwrap();
    t.demo_activity = Some(Activity::Idle);
    t.set_insights(crate::panes::insights::Insights::from_transcript(bro_core::Harness::Claude, &transcript, None));
    a.pump_voice();
}

#[test]
fn panels_schedules_and_stop_reach_the_orchestrator_session() {
    use bro_bridge::OrchestratorCommand as C;
    let mut a = app(true);
    let boss = ready_orchestrator(&mut a, bro_core::Harness::Claude);
    a.orchestrator_command(C::Message { id: "item1".into(), text: " is anything stuck? ".into(), voice: false, focused: None, tag: None });
    assert!(typed(&a, boss).contains("[panel] is anything stuck?"), "{:?}", typed(&a, boss));
    assert!(matches!(&a.voice.awaiting[..], [w] if w.reply == super::voice::Reply::Panel("item1".into())), "the panel waits for the answer");
    a.orchestrator_command(C::Scheduled { id: "ab12cd34".into(), name: "toast check".into(), prompt: "check Toast's tests".into(), persist: true });
    assert!(!typed(&a, boss).contains("[schedule"), "a schedule cannot steal the panel's uncorrelated turn");
    assert_eq!(a.voice.queue.len(), 1);
    a.orchestrator_command(C::Cancel);
    assert!(typed(&a, boss).ends_with('\x1b'), "stop is esc");
    assert_eq!(a.voice.queue.len(), 1, "a separately scheduled trigger remains queued");
    // the orchestrator closes: whoever waits hears so, and its session schedule goes
    a.close(boss);
    assert!(a.voice.awaiting.is_empty());
}

#[test]
fn the_orchestrator_clears_its_own_context_once_its_turn_ends() {
    use bro_bridge::OrchestratorCommand as C;
    for (harness, command) in [(bro_core::Harness::Claude, "/clear"), (bro_core::Harness::Codex, "/new")] {
        let mut a = app(true);
        let boss = ready_orchestrator(&mut a, harness);
        // asked mid-turn (the tool call itself): nothing yet
        a.panes.get_mut(&boss).unwrap().as_term().unwrap().demo_activity = Some(Activity::Working);
        a.orchestrator_command(C::ClearContext { handoff: Some("Toast runs the tests\nin justgains".into()) });
        a.orchestrator_command(C::Message { id: "later".into(), text: "status".into(), voice: false, focused: None, tag: None });
        assert_eq!(typed(&a, boss), "", "waits for the turn to end, and so does what came after");
        // the turn ended a moment ago: the command goes in, the handoff and the rest wait for it to settle
        a.panes.get_mut(&boss).unwrap().as_term().unwrap().demo_activity = Some(Activity::Idle);
        a.pump_voice();
        assert_eq!(typed(&a, boss), "", "idle, but only just");
        a.voice.idle_since = Some(Instant::now() - Duration::from_secs(2));
        a.pump_voice();
        assert_eq!(typed(&a, boss), command, "{harness:?}");
        assert!(a.toasts.latest().unwrap().text.contains("fresh conversation"));
        a.voice.hold_until = Some(Instant::now() - Duration::from_millis(1));
        a.pump_voice();
        let after = typed(&a, boss);
        assert!(after.contains("[fresh start · your handoff notes] Toast runs the tests in justgains"), "{after:?}");
        assert!(!after.contains("[panel] status"), "the handoff gets its own correlated turn: {after:?}");
        let handoff = inbox_request_id(&a,boss);
        inbox_reply(&mut a,boss,&handoff,"Handoff restored");
        assert!(typed(&a,boss).contains("[panel] status"), "the next request follows the completed handoff");
    }
}

#[test]
fn inbox_correlates_two_requests_and_rejects_delayed_or_unrelated_replies() {
    use bro_bridge::OrchestratorCommand as C;
    let mut a = app(true);
    let boss = ready_orchestrator(&mut a,bro_core::Harness::Claude);
    let message = |id:&str,text:&str| C::Message { id:id.into(),text:text.into(),voice:false,focused:None,tag:None };
    a.orchestrator_command(message("a","Task A"));
    let first=inbox_request_id(&a,boss);
    a.orchestrator_command(message("b","Task B"));
    assert_eq!((a.voice.awaiting.len(),a.voice.queue.len()),(1,1));
    inbox_reply(&mut a,boss,"another-request","An unrelated answer");
    assert_eq!((a.voice.awaiting.len(),a.voice.queue.len()),(1,1));
    assert!(!typed(&a,boss).contains("[panel] Task B"));
    inbox_reply(&mut a,boss,&first,"A complete");
    assert_eq!((a.voice.awaiting.len(),a.voice.queue.len()),(1,0));
    let second=inbox_request_id(&a,boss);
    assert_ne!(first,second);
    inbox_reply(&mut a,boss,&first,"Delayed A completion");
    assert_eq!(a.voice.awaiting.len(),1,"A cannot resolve B");
    inbox_reply(&mut a,boss,&second,"B complete");
    assert!(a.voice.awaiting.is_empty());
}

#[test]
fn inbox_waits_for_a_ready_prompt_and_context_clear_keeps_awaiting_work() {
    use bro_bridge::OrchestratorCommand as C;
    let mut a=app(true);
    let boss=ready_orchestrator(&mut a,bro_core::Harness::Claude);
    a.panes.get_mut(&boss).unwrap().as_term().unwrap().demo_activity=Some(Activity::Working);
    a.orchestrator_command(C::Message { id:"a".into(),text:"Work A".into(),voice:false,focused:None,tag:None });
    assert!(typed(&a,boss).is_empty(),"ordinary assignments wait while a turn is running");
    a.panes.get_mut(&boss).unwrap().as_term().unwrap().demo_activity=Some(Activity::Blocked);
    a.pump_voice();assert!(typed(&a,boss).is_empty());
    a.panes.get_mut(&boss).unwrap().as_term().unwrap().demo_activity=Some(Activity::Idle);
    a.pump_voice();let first=inbox_request_id(&a,boss);
    a.orchestrator_command(C::ClearContext { handoff:None });
    a.voice.idle_since=Some(Instant::now()-Duration::from_secs(3));
    a.pump_voice();
    assert!(!typed(&a,boss).contains("/clear"),"idle alone cannot discard an awaiting request");
    assert_eq!(a.voice.awaiting.len(),1);
    inbox_reply(&mut a,boss,&first,"A completed");
    assert!(typed(&a,boss).contains("/clear"));
}

#[test]
fn inbox_persists_send_intent_off_thread_before_keys_and_reopens_without_replay() {
    use bro_bridge::OrchestratorCommand as C;
    let dir=tempfile::tempdir().unwrap();let path=dir.path().join("inbox.json");
    let mut a=app(true);let boss=ready_orchestrator(&mut a,bro_core::Harness::Claude);
    let rx=a.test_inbox_store(path.clone());
    a.orchestrator_command(C::Message {id:"original-panel".into(),text:"perform one side effect".into(),voice:false,focused:None,tag:None});
    assert!(typed(&a,boss).is_empty(),"loading/saving cannot submit before acknowledgment");
    let until=Instant::now()+Duration::from_secs(5);
    while typed(&a,boss).is_empty() {
        let Event::OrchestratorInbox(update)=rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap() else {panic!()};
        a.inbox_update(*update);
        a.pump_voice();
    }
    let saved:serde_json::Value=serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["awaiting"][0]["reply"]["Panel"],"original-panel");
    assert!(saved["queue"].as_array().unwrap().is_empty());
    drop(a);
    let mut reopened=app(true);let fresh=ready_orchestrator(&mut reopened,bro_core::Harness::Claude);
    let rx=reopened.test_inbox_store(path);
    let until=Instant::now()+Duration::from_secs(5);
    while reopened.voice.awaiting.is_empty() {
        let Event::OrchestratorInbox(update)=rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap() else {panic!()};
        reopened.inbox_update(*update);reopened.pump_voice();
    }
    assert!(typed(&reopened,fresh).is_empty(),"uncertain sent work never replays into a new session");
    assert_eq!(reopened.voice.awaiting[0].reply,super::voice::Reply::Panel("original-panel".into()));
}

#[test]
fn inbox_timeout_retains_the_original_response_handle_until_real_completion() {
    use bro_bridge::OrchestratorCommand as C;
    let mut a=app(true);let boss=ready_orchestrator(&mut a,bro_core::Harness::Claude);
    a.orchestrator_command(C::Message {id:"slow".into(),text:"long operation".into(),voice:false,focused:None,tag:None});
    let id=inbox_request_id(&a,boss);
    a.voice.awaiting[0].since-=Duration::from_secs(300);a.pump_voice();
    assert_eq!(a.voice.awaiting.len(),1,"status notice is nonterminal");
    inbox_reply(&mut a,boss,&id,"The actual result");assert!(a.voice.awaiting.is_empty());
}

#[test]
fn inbox_explicit_answer_targets_the_blocked_request_without_starting_queued_work() {
    use bro_bridge::OrchestratorCommand as C;
    let mut a=app(true);let boss=ready_orchestrator(&mut a,bro_core::Harness::Claude);
    a.orchestrator_command(C::Message {id:"a".into(),text:"Task A".into(),voice:false,focused:None,tag:None});
    let target=inbox_request_id(&a,boss);
    a.panes.get_mut(&boss).unwrap().as_term().unwrap().demo_activity=Some(Activity::Blocked);
    a.orchestrator_command(C::Message {id:"b".into(),text:"Task B".into(),voice:false,focused:None,tag:None});
    a.orchestrator_command(C::Control {id:"bad-control".into(),text:"must not be typed".into(),request_id:Some("wrong-request".into()),kind:"answer".into()});
    assert!(!typed(&a,boss).contains("must not be typed"));
    a.orchestrator_command(C::Control {id:"answer".into(),text:"Use the existing folder".into(),request_id:Some("a".into()),kind:"answer".into()});
    assert!(typed(&a,boss).contains("Use the existing folder"));
    assert!(!typed(&a,boss).contains("[panel] Task B"));
    assert_eq!((a.voice.awaiting.len(),a.voice.queue.len()),(1,1),"control delivery acknowledges input; A retains its result handle");
    inbox_reply(&mut a,boss,&target,"A completed");
    assert!(typed(&a,boss).contains("[panel] Task B"));
}

#[test]
fn tasks_view_exposes_outcome_states_and_keeps_working_sessions_open() {
    let mut a=app(true);
    let before=a.panes.values().filter(|p|p.is_terminal()).count();
    a.run_act(Act::Tasks);
    let text=draw(&mut a);
    assert!(text.contains("Tasks")&&text.contains("Needs review"),"{text}");
    assert!(text.contains("queued")&&text.contains("accepted"),"{text}");
    assert_eq!(a.panes.values().filter(|p|p.is_terminal()).count(),before);
    a.run_act(Act::Tasks);
    assert_eq!(a.panes.values().filter(|p|p.view()==Some("tasks")).count(),1,"one task pane is reused");
}

#[test]
fn a_phone_opens_the_one_orchestrator_by_its_profile_id() {
    let create = |a: &mut App| {
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        let req = bro_bridge::CreateRequest { profile_id: Some(crate::app::sessions::ORCHESTRATOR_PROFILE.into()), ..Default::default() };
        a.bridge_command(bro_bridge::BridgeCommand::Create { req, reply });
        answer.try_recv()
    };
    let mut a = app(true);
    // none yet: it starts (the reply waits for the launch), and a second ask doesn't start another
    assert!(create(&mut a).is_err(), "answered once the launch lands");
    assert!(!a.orchestrator_pending.is_empty());
    let again = create(&mut a).expect("answered at once").unwrap_err().to_string();
    assert!(again.contains("already starting"), "{again}");

    // running: its session id, no new pane
    land_orchestrator(&mut a);
    let boss = a.orchestrator_pane().unwrap();
    let sid = a.panes[&boss].as_term_ref().unwrap().meta.sid.clone();
    let panes = a.panes.len();
    assert_eq!(create(&mut a).expect("answered at once").unwrap(), sid);
    assert_eq!(a.panes.len(), panes);
}

#[test]
fn tiled_edges_drag_hold_through_new_sessions_and_double_click_lets_go() {
    use crate::panes::term::Term;
    let mut a = app(true);
    let meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
    a.run_act(Act::TileAll);
    draw(&mut a);
    let ev = |kind, x, y| MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE };
    let rect = |a: &App, id| a.outer.iter().find(|(p, _)| *p == id).unwrap().1;
    // a pane with another tile across its right edge
    let (id, r) = a.outer.iter().copied().find(|(_, r)| a.tile_edge(Position { x: r.right() - 1, y: r.y + r.height / 2 }).is_some_and(|e| e.1 == 0 && e.2)).expect("a vertical tile edge");
    let (x, y) = (r.right() - 1, r.y + r.height / 2);
    let cell = |a: &mut App, x, y| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, H)).unwrap();
        term.draw(|f| a.draw(f)).unwrap();
        term.backend().buffer()[(x, y)].symbol().to_string()
    };
    a.mouse(ev(MouseEventKind::Moved, x, y));
    assert_eq!(cell(&mut a, x, y), "↔", "hovering an edge shows its handle");
    a.mouse(ev(MouseEventKind::Down(MouseButton::Left), x, y));
    a.mouse(ev(MouseEventKind::Drag(MouseButton::Left), x - 6, y));
    a.mouse(ev(MouseEventKind::Up(MouseButton::Left), x - 6, y));
    draw(&mut a);
    let held = r.right() - 6;
    assert_eq!(rect(&a, id).right(), held, "the edge follows the drag");
    assert_eq!(a.locks.len(), 1);
    assert!(!a.stack_zoom && a.sel.is_none());
    a.mouse(ev(MouseEventKind::Moved, 0, 0));
    let now = rect(&a, id);
    assert!((now.y..now.bottom()).any(|y| cell(&mut a, held - 1, y) == "↔"), "a held edge keeps its handle");
    shot(&mut a, "tiled-held-edge");
    // a new session re-flows the tiles; closing it brings back the same arrangement with the edge held
    let added = a.new_tab(Box::new(Term::fixed(meta, "new session", a.svc.clone())));
    draw(&mut a);
    assert_eq!(a.locks.len(), 1);
    a.close(added);
    draw(&mut a);
    assert_eq!(rect(&a, id).right(), held);
    // grabbing the same divider from the other side moves the same lock
    let other = a.outer.iter().copied().find(|(p, q)| *p != id && q.x >= held && q.x <= held + 2 && q.y <= y && y < q.bottom()).expect("the pane across").1;
    a.mouse(ev(MouseEventKind::Down(MouseButton::Left), other.x, y));
    a.mouse(ev(MouseEventKind::Drag(MouseButton::Left), other.x + 3, y));
    a.mouse(ev(MouseEventKind::Up(MouseButton::Left), other.x + 3, y));
    draw(&mut a);
    assert_eq!(a.locks.len(), 1);
    assert_eq!(a.locks[0].pane, id);
    assert_eq!(rect(&a, id).right(), held + 3);
    // double-click a held edge: it lets go (and doesn't zoom)
    let (x, y) = (held + 2, y);
    a.mouse(ev(MouseEventKind::Down(MouseButton::Left), x, y));
    a.mouse(ev(MouseEventKind::Up(MouseButton::Left), x, y));
    a.mouse(ev(MouseEventKind::Down(MouseButton::Left), x, y));
    a.mouse(ev(MouseEventKind::Up(MouseButton::Left), x, y));
    draw(&mut a);
    assert!(a.locks.is_empty());
    assert!(!a.stack_zoom);
    assert_eq!(rect(&a, id), r, "back to the flowing layout");
    // closing the pane drops its lock
    a.mouse(ev(MouseEventKind::Down(MouseButton::Left), r.right() - 1, r.y + r.height / 2));
    a.mouse(ev(MouseEventKind::Drag(MouseButton::Left), r.right() - 4, r.y + r.height / 2));
    a.mouse(ev(MouseEventKind::Up(MouseButton::Left), r.right() - 4, r.y + r.height / 2));
    assert_eq!(a.locks.len(), 1);
    a.close(id);
    a.after_events();
    assert!(a.locks.is_empty());
}

#[test]
fn settings_sections_open_from_the_left_or_say_where_they_sit() {
    let mut a = app(false);
    a.run_act(Act::Settings);
    let s = draw(&mut a);
    let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains("Updates")).expect("Updates down the left");
    let x = line[..line.find("Updates").unwrap()].chars().count();
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x as u16, row: y as u16, modifiers: KeyModifiers::NONE });
    let s = draw(&mut a);
    assert!(s.contains("Check for updates") && s.contains("New bro releases from GitHub"), "{s}");
    // too narrow for the list: the title counts instead
    let mut small = ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, H)).unwrap();
    small.draw(|f| a.draw(f)).unwrap();
    let s = testkit::dump(small.backend().buffer());
    assert!(s.contains("Updates  14 of 15") && !s.contains("SETTINGS"), "{s}");
}

fn tab_key(a: &App, name: &str) -> String {
    a.project_tabs().into_iter().find(|t| t.name == name).unwrap_or_else(|| panic!("a {name} project with sessions")).key
}

/// The first session the demo runs in `project`.
fn session_in(a: &App, project: &str) -> PaneId {
    a.live_infos().into_iter().filter(|l| l.project_name == project).min_by_key(|l| l.seq).unwrap_or_else(|| panic!("a session in {project}")).pane
}

fn strip_line(a: &mut App) -> String {
    let s = draw(a);
    let y = a.strip.y as usize;
    s.lines().nth(y).unwrap_or_default().to_string()
}

fn strip_hit(a: &App, want: &super::project_tabs::StripHit) -> Option<Rect> {
    a.side_hits.iter().find_map(|(r, h)| matches!(h, SideHit::Strip(x) if x == want).then_some(*r))
}

#[test]
fn orchestrators_are_a_scope_only_while_an_orchestrator_is_open() {
    use super::project_tabs::StripTab;
    let mut a = app(true);
    assert!(a.orchestrator_panes().is_empty());
    assert!(!a.scope_items(&a.project_tabs()).contains(&StripTab::Orchestrator));

    land_orchestrator(&mut a);
    let id = a.orchestrator_panes()[0];
    assert!(a.scope_items(&a.project_tabs()).contains(&StripTab::Orchestrator));
    a.show_tab(StripTab::Orchestrator);
    assert_eq!(a.scope, StripTab::Orchestrator);
    assert_eq!(a.session_tabs().iter().map(|t| t.id).collect::<Vec<_>>(), vec![id], "the tabs list only the orchestrators");
    assert!(strip_line(&mut a).contains("Orchestrator"));

    a.close(id);
    assert!(!a.scope_items(&a.project_tabs()).contains(&StripTab::Orchestrator));
    a.after_events();
    assert_ne!(a.scope, StripTab::Orchestrator, "closing the last orchestrator gives the tabs back to your sessions");
}

fn click_at(a: &mut App, r: Rect, button: MouseButton) {
    a.mouse(MouseEvent { kind: MouseEventKind::Down(button), column: r.x + 1, row: r.y, modifiers: KeyModifiers::NONE });
}

#[test]
fn session_tabs_say_what_each_session_is_doing_by_shape() {
    use super::project_tabs::StripHit;
    let mut a = app(true);
    // the projects' tallies (the window's sidebar shows them)
    let tabs = a.project_tabs();
    let bro = tabs.iter().find(|t| t.name == "bro-cli-v2").unwrap();
    assert_eq!((bro.live, bro.working, bro.blocked, bro.done), (3, 1, 0, 1));
    let gains = tabs.iter().find(|t| t.name == "justgains").unwrap();
    assert_eq!((gains.live, gains.blocked), (1, 1));
    a.sidebar = false;
    // the tab of `id` on the strip as drawn for `project`
    let tab_text = |a: &mut App, project: &str, id: PaneId| {
        a.show_tab(super::project_tabs::StripTab::Project(tab_key(a, project)));
        let strip = strip_line(a);
        let r = strip_hit(a, &StripHit::Session(id)).unwrap_or_else(|| panic!("session {id}'s tab: {strip}"));
        (strip.chars().skip(r.x as usize).take(r.width as usize).collect::<String>(), strip)
    };
    let sessions = a.session_tabs();
    let working = sessions.iter().find(|t| t.working).unwrap().id;
    let done = sessions.iter().find(|t| t.done).unwrap().id;
    let (text, strip) = tab_text(&mut a, "bro-cli-v2", working);
    assert!(strip.contains("bro-cli-v2") && strip.contains("▦ All 3"), "{strip}");
    let harness = a.panes[&working].as_term_ref().unwrap().meta.harness;
    assert!(text.starts_with(&format!(" {} ", crate::ui::harness_glyph(harness))), "agent first: {strip}");
    assert!(["◐", "◓", "◑", "◒"].iter().any(|g| text.trim_end().ends_with(g)), "working spinner after the name: {strip}");
    let (text, strip) = tab_text(&mut a, "bro-cli-v2", done);
    assert!(text.contains('✓') && !text.contains('●'), "finished unseen: a tick, not a dot: {strip}");
    let asks = session_in(&a, "justgains");
    let (text, strip) = tab_text(&mut a, "justgains", asks);
    assert!(text.contains('●'), "waiting on you: a dot: {strip}");
    assert!(!strip.contains("▦ All"), "one session needs no All: {strip}");
    let shell = session_in(&a, "terminal");
    let (text, strip) = tab_text(&mut a, "terminal", shell);
    assert!(text.trim_end().ends_with('○'), "nothing working: a ring after the name: {strip}");
    // the sidebar's tile row gives way to the strip's All
    a.sidebar = true;
    a.show_tab(super::project_tabs::StripTab::Project(tab_key(&a, "bro-cli-v2")));
    draw(&mut a);
    assert!(!a.side_hits.iter().any(|(_, h)| matches!(h, SideHit::TileAll)));
}

#[test]
fn a_project_tab_unzooms_picks_the_project_and_its_light_follows_the_screen() {
    use super::project_tabs::StripTab;
    let mut a = app(true);
    a.run_act(Act::TileAll);
    a.run_act(Act::Zoom);
    assert!(a.stack_zoom);
    let bro = tab_key(&a, "bro-cli-v2");
    a.show_tab(StripTab::Project(bro.clone()));
    assert!(!a.stack_zoom, "the project's grid, not the session zoomed in All");
    assert_eq!(a.visible().len(), 3);
    let root = a.project_tabs().into_iter().find(|t| t.key == bro).unwrap().root;
    assert_eq!(a.preferred_dir(), Some(root), "new sessions start in the project you're looking at");

    // out of a grid, a one-session project shows on its own, and its light is on only while that's on screen
    a.clear_stack();
    let gains = tab_key(&a, "justgains");
    a.show_tab(StripTab::Project(gains.clone()));
    assert!(!a.tile_all && a.tile_project.is_none());
    assert_eq!(a.showing_tab(), Some(StripTab::Project(gains.clone())));
    a.run_act(Act::NextSession);
    assert_ne!(a.showing_tab(), Some(StripTab::Project(gains)));
}

#[test]
fn a_session_started_from_the_phone_keeps_you_on_your_project() {
    use super::project_tabs::StripTab;
    let mut a = app(true);
    let bro = tab_key(&a, "bro-cli-v2");
    a.show_tab(StripTab::Project(bro.clone()));
    let looking = a.focused();
    let mut spec = orchestrator_spec(bro_core::Harness::Claude);
    spec.orchestrator = false;
    spec.cwd = crate::services::demo::root().join("justgains");
    let cmd = bro_core::launch::CommandSpec { program: "definitely-not-a-program-xyz".into(), label: "claude".into(), cwd: spec.cwd.clone(), ..Default::default() };
    let (reply, _answer) = tokio::sync::oneshot::channel();
    a.launched(crate::services::Launched { spec, place: Place::Tab, reply: Some(reply), trust_folder: false, name: None, remember: false, result: Ok(cmd), route_id: None, note: None, into: None });
    assert_eq!(a.tile_project.as_deref(), Some(bro.as_str()), "still on your project's sessions");
    assert_eq!(a.focused(), looking);
    assert_eq!(a.visible().len(), 3);
    a.after_events();
    assert_eq!(a.scope, StripTab::Project(bro));
    // one you start yourself in another project takes you to its sessions
    let gains_root = crate::services::demo::root().join("justgains");
    a.open_shell(Some(gains_root), Place::Tab);
    assert_eq!(a.showing_tab(), Some(StripTab::Project(tab_key(&a, "justgains"))));
}

#[test]
fn band_text_reads_on_bright_and_deep_project_colors() {
    use ratatui::style::Color;
    let light = crate::theme::get("paper");
    assert_eq!(crate::ui::ink_on(Color::Rgb(0xdf, 0x8e, 0x1d), &light), light.deep(), "dark text on a yellow band");
    assert_eq!(crate::ui::ink_on(Color::Rgb(30, 40, 120), &light), Color::Rgb(255, 255, 255), "white on a deep one");
    let dark = crate::theme::get("graphite");
    assert_eq!(crate::ui::ink_on(Color::Blue, &dark), dark.deep(), "a named color keeps the theme's ink");
}

/// The strip's text on row `y` of `term`.
fn strip_row(term: &ratatui::Terminal<ratatui::backend::TestBackend>, y: u16) -> String {
    let w = term.backend().buffer().area.width;
    (0..w).map(|x| term.backend().buffer()[(x, y)].symbol().to_string()).collect()
}

/// The sessions whose tabs were drawn last.
fn drawn_tabs(a: &App, ids: &[PaneId]) -> Vec<PaneId> {
    ids.iter().copied().filter(|id| strip_hit(a, &super::project_tabs::StripHit::Session(*id)).is_some()).collect()
}

/// Crowd bro-cli-v2 with three more shells and list its sessions in the tabs: their panes, in tab order.
fn crowd_bro(a: &mut App) -> Vec<PaneId> {
    for _ in 0..3 {
        a.open_shell(Some(crate::services::demo::root().join("bro-cli-v2")), Place::Tab);
    }
    a.show_tab(super::project_tabs::StripTab::Project(tab_key(a, "bro-cli-v2")));
    a.session_tabs().into_iter().map(|t| t.id).collect()
}

#[test]
fn crowded_tabs_scroll_with_the_one_showing_in_view_and_arrows_that_page() {
    use super::project_tabs::{SessionTab, StripHit};
    use ratatui::{backend::TestBackend, Terminal};
    let mut a = app(true);
    a.sidebar = false;
    let ids = crowd_bro(&mut a);
    let last = *ids.last().unwrap();
    a.click_session_tab(SessionTab::Session(last));
    let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    assert_eq!(a.strip.height, 1, "scrolling keeps one row");
    assert!(strip_hit(&a, &StripHit::Session(last)).is_some(), "the showing tab is brought into view");
    assert!(strip_hit(&a, &StripHit::Session(ids[0])).is_none(), "the first is scrolled past");
    let row = strip_row(&term, a.strip.y);
    assert!(row.contains('◂'), "an arrow back, saying how many are past it: {row}");
    assert!(strip_hit(&a, &StripHit::More).is_none(), "nothing folds into the palette while they scroll");

    // the arrow pages back, and stays there (the showing tab is only brought into view when it changes)
    let back = strip_hit(&a, &StripHit::Scroll(false)).expect("an arrow back");
    click_at(&mut a, back, MouseButton::Left);
    assert!(matches!(a.overlay, Overlay::None));
    term.draw(|f| a.draw(f)).unwrap();
    assert!(strip_hit(&a, &StripHit::Scroll(true)).is_some(), "and one on, past what's now hidden");
    let shown = drawn_tabs(&a, &ids);
    assert!(!shown.contains(&last));
    term.draw(|f| a.draw(f)).unwrap();
    assert_eq!(drawn_tabs(&a, &ids), shown, "a redraw keeps the scroll");

    // the wheel scrolls rather than switching while they're crowded
    let showing = a.showing_session();
    let strip = a.strip;
    a.mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: strip.x + 2, row: strip.y, modifiers: KeyModifiers::NONE });
    term.draw(|f| a.draw(f)).unwrap();
    assert_eq!(a.showing_session(), showing);
    assert_ne!(drawn_tabs(&a, &ids), shown, "on along them");

    // the keys' pick is brought into view too
    a.run_act(Act::FocusSidebar);
    key(&mut a, KeyCode::Home, KeyModifiers::NONE);
    term.draw(|f| a.draw(f)).unwrap();
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    term.draw(|f| a.draw(f)).unwrap();
    assert!(strip_hit(&a, &StripHit::Session(ids[0])).is_some());
}

#[test]
fn crowded_tabs_can_stack_into_rows_and_fold_into_plus_n_when_those_run_out() {
    use super::project_tabs::StripHit;
    use ratatui::{backend::TestBackend, Terminal};
    let mut a = app(true);
    let mut s = a.svc.settings();
    s.tab_overflow = bro_core::config::TabOverflow::Stack;
    a.svc.save_settings(s);
    a.sidebar = false;
    let ids = crowd_bro(&mut a);
    let mut term = Terminal::new(TestBackend::new(60, 30)).unwrap();
    term.draw(|f| a.draw(f)).unwrap();
    assert!(a.strip.height >= 2, "crowded tabs wrap onto more rows");
    assert_eq!(drawn_tabs(&a, &ids), ids, "every tab shows");
    let wrapped = ids.iter().filter_map(|id| strip_hit(&a, &StripHit::Session(*id))).find(|r| r.y > a.strip.y).expect("a tab on a second row");
    assert_eq!(wrapped.x, a.strip.x, "a row under the first starts at the strip's edge");
    assert!(a.body.y >= a.strip.y + a.strip.height, "the sessions start under the rows");

    // a short screen has room for one row: what doesn't fit folds into +N, which lists every session
    let mut short = Terminal::new(TestBackend::new(60, 10)).unwrap();
    short.draw(|f| a.draw(f)).unwrap();
    assert_eq!(a.strip.height, 1);
    let more = strip_hit(&a, &StripHit::More).expect("the rest fold into +N");
    let folded = ids.len() - drawn_tabs(&a, &ids).len();
    assert!(strip_row(&short, a.strip.y).contains(&format!("+{folded}")), "{}", strip_row(&short, a.strip.y));
    click_at(&mut a, more, MouseButton::Left);
    let Overlay::Palette(p) = &a.overlay else { panic!("+N lists every session") };
    let m = p.matches();
    assert_eq!(m.len(), ids.len(), "each session the tabs list");
    assert!(m.iter().all(|&i| matches!(p.items[i].cmd, crate::palette::Cmd::Session(_))));
}

#[test]
fn keys_step_through_projects_go_back_and_drive_the_strip() {
    use super::project_tabs::{SessionTab, StripTab};
    let mut a = app(true);
    draw(&mut a);
    let order: Vec<String> = a.project_tabs().into_iter().map(|t| t.key).collect();
    // alt+0 lists every session; from the list, ctrl+t tiles them
    key(&mut a, KeyCode::Char('0'), KeyModifiers::ALT);
    assert!(a.session_list_open());
    key(&mut a, KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert!(!a.overlay.is_open());
    assert_eq!(a.showing_tab(), Some(StripTab::All));
    a.follow_tab();
    key(&mut a, KeyCode::Char('J'), KeyModifiers::ALT);
    assert_eq!(a.showing_tab(), Some(StripTab::Project(order[0].clone())), "in a grid, alt+J is the next project");
    a.follow_tab();
    assert_eq!(a.scope, StripTab::Project(order[0].clone()), "and the tabs list its sessions");
    key(&mut a, KeyCode::Char('J'), KeyModifiers::ALT);
    assert_eq!(a.showing_tab(), Some(StripTab::Project(order[1].clone())));
    a.follow_tab();
    key(&mut a, KeyCode::Char('l'), KeyModifiers::ALT);
    assert_eq!(a.showing_tab(), Some(StripTab::Project(order[0].clone())), "alt+l: the one before");
    a.follow_tab();
    key(&mut a, KeyCode::Char('K'), KeyModifiers::ALT);
    assert_eq!(a.showing_tab(), Some(StripTab::All));
    a.follow_tab();
    assert_eq!(a.scope, StripTab::All);
    draw(&mut a);
    assert_eq!(a.strip.height, 0, "every session tiled: no tabs");

    // with the sidebar hidden the strip takes alt+b: arrows pick, ⏎ shows
    a.show_tab(StripTab::Project(tab_key(&a, "bro-cli-v2")));
    a.run_act(Act::ToggleSidebar);
    draw(&mut a);
    a.run_act(Act::FocusSidebar);
    assert_eq!(a.strip_sel, Some(0), "on the tab showing: All");
    assert!(!a.side_focus);
    let first = a.session_tabs()[0].id;
    key(&mut a, KeyCode::Right, KeyModifiers::NONE);
    draw(&mut a);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.strip_sel, None);
    assert_eq!(a.showing_session(), Some(SessionTab::Session(first)), "⏎: that session on its own");
    assert!(!a.stacked());
    a.run_act(Act::FocusSidebar);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(a.strip_sel, None);
}

#[test]
fn the_tabs_follow_you_to_a_session_outside_what_they_list() {
    use super::project_tabs::{SessionTab, StripTab};
    let mut a = app(true);
    let bro = tab_key(&a, "bro-cli-v2");
    a.show_tab(StripTab::Project(bro.clone()));
    a.after_events();
    assert_eq!(a.scope, StripTab::Project(bro.clone()));
    // going to a session in another project (a key, an ask in the sidebar) brings its project's
    let gains = session_in(&a, "justgains");
    a.clear_stack();
    a.go_session(gains);
    a.after_events();
    assert_eq!(a.scope, StripTab::Project(tab_key(&a, "justgains")));
    // every session tiled holds as you move about their grid
    a.show_tab(StripTab::All);
    a.after_events();
    a.run_act(Act::NextSession);
    a.after_events();
    assert_eq!(a.scope, StripTab::All);
    // a project's sessions, with one of them shown on its own: the tabs stay on the project
    a.show_tab(StripTab::Project(bro.clone()));
    let one = a.session_tabs()[1].id;
    a.click_session_tab(SessionTab::Session(one));
    a.after_events();
    assert_eq!(a.scope, StripTab::Project(bro));
    assert_eq!(a.visible(), vec![one]);
    // a project row in the window's sidebar lists its sessions (it doesn't toggle back to every session)
    a.side.compact = true;
    let gains_key = tab_key(&a, "justgains");
    let row = a.rows().iter().position(|r| matches!(r, crate::sidebar::Row::Project { key, .. } if *key == gains_key)).unwrap();
    a.activate_row(row);
    a.activate_row(row);
    assert_eq!(a.scope, StripTab::Project(gains_key));
    assert_eq!(a.visible(), vec![gains]);
}

#[test]
fn projects_with_nothing_running_fold_into_recent_and_open_by_click_or_down() {
    use crate::sidebar::Row;
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    for name in ["quiet-one", "quiet-two"] {
        std::fs::create_dir_all(dir.path().join(name)).unwrap();
        a.open_projects.add(dir.path().join(name));
    }
    a.side.compact = true;
    let names = |a: &App| a.rows().iter().filter_map(|r| match r { Row::Project { name, .. } => Some(name.clone()), _ => None }).collect::<Vec<_>>();
    let folded = names(&a);
    assert!(!folded.is_empty() && !folded.iter().any(|n| n.starts_with("quiet")), "only projects with sessions running: {folded:?}");
    assert!(a.recent_folded());
    // a click on Recent's heading opens it, again folds it
    a.toggle_recent();
    let open = names(&a);
    assert_eq!(open[..folded.len()], folded[..], "after the running ones");
    assert!(open.ends_with(&["quiet-one".to_string(), "quiet-two".to_string()]), "never used: last, as opened {open:?}");
    a.toggle_recent();
    assert_eq!(names(&a), folded);
    // down past the last project opens it onto its first
    a.side_focus = true;
    a.side_sel = a.rows().len() - 1;
    key(&mut a, KeyCode::Down, KeyModifiers::NONE);
    assert!(!a.recent_folded());
    assert!(matches!(a.rows().get(a.side_sel), Some(Row::Project { name, .. }) if *name == open[folded.len()]), "onto Recent's first");
    // the filter finds one folded away
    a.toggle_recent();
    a.side.filter = "two".into();
    assert_eq!(names(&a), ["quiet-two"]);
}

#[test]
fn attention_moves_on_to_the_next_session_and_follows_it_to_its_project() {
    use super::project_tabs::StripTab;
    let mut a = app(true);
    let order = crate::sidebar::live_order(&a.live_infos(), &a.past_infos(), &a.open_infos());
    for &id in &order[..3] {
        a.panes.get_mut(&id).unwrap().as_term().unwrap().demo_activity = Some(Activity::Blocked);
    }
    let blocked: Vec<PaneId> = order.iter().copied().filter(|id| a.panes[id].activity() == Some(Activity::Blocked)).collect();
    assert!(blocked.len() >= 3);
    a.focus_pane(blocked[0]);
    a.run_act(Act::Attention);
    assert_eq!(a.focused(), Some(blocked[1]));
    a.run_act(Act::Attention);
    assert_eq!(a.focused(), Some(blocked[2]), "again: the one after, not back to the first");

    // in a project's grid, a session elsewhere brings its project's
    let bro = tab_key(&a, "bro-cli-v2");
    a.show_tab(StripTab::Project(bro));
    let gains = tab_key(&a, "justgains");
    let target = a.live_infos().into_iter().find(|l| l.project_key == gains).unwrap().pane;
    a.go_session(target);
    assert_eq!(a.tile_project.as_deref(), Some(gains.as_str()));
    assert_eq!(a.focused(), Some(target));
}

#[test]
fn the_mouse_wheels_through_tabs_middle_click_closes_and_tabs_leave_the_launcher() {
    use super::project_tabs::{SessionTab, StripHit};
    let mut a = app(true);
    a.sidebar = false;
    a.show_tab(super::project_tabs::StripTab::Project(tab_key(&a, "bro-cli-v2")));
    draw(&mut a);
    let strip = a.strip;
    let wheel = |a: &mut App| a.mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: strip.x + 2, row: strip.y, modifiers: KeyModifiers::NONE });
    assert_eq!(a.showing_session(), Some(SessionTab::Grid));
    wheel(&mut a);
    let first = a.showing_session();
    assert!(matches!(first, Some(SessionTab::Session(_))), "the next tab: the first session");
    wheel(&mut a);
    assert_eq!(a.showing_session(), first, "one burst, one tab");

    // a middle click closes a session, asking first while its agent works
    let busy = a.session_tabs().into_iter().find(|t| t.working).unwrap().id;
    draw(&mut a);
    let r = strip_hit(&a, &StripHit::Session(busy)).unwrap();
    click_at(&mut a, r, MouseButton::Middle);
    assert!(matches!(a.overlay, Overlay::Confirm(_)), "closing a working session asks first");
    a.overlay = Overlay::None;
    assert!(a.panes.contains_key(&busy));

    let other = a.session_tabs().into_iter().find(|t| t.done).unwrap().id;
    a.open_launcher(None, Place::Tab);
    draw(&mut a);
    let r = strip_hit(&a, &StripHit::Session(other)).unwrap();
    click_at(&mut a, r, MouseButton::Left);
    assert!(matches!(a.overlay, Overlay::None), "the launcher closes when a tab is clicked");
    assert_eq!(a.visible(), vec![other]);
}

#[test]
fn session_tabs_and_session_rows_close_new_session_and_settings() {
    use super::project_tabs::StripHit;
    for settings in [false, true] {
        for target in ["all", "tab", "row"] {
            let mut a = app(true);
            draw(&mut a); // the tabs list the project of the session you're on
            let other = a.session_tabs().into_iter().map(|t| t.id).find(|id| Some(*id) != a.focused()).unwrap();
            let sessions: std::collections::HashSet<_> = a.panes.iter().filter(|(_, p)| p.is_terminal()).map(|(id, _)| *id).collect();
            let settings_id = if settings {
                a.open_view("settings");
                Some(a.focused().unwrap())
            } else {
                a.open_launcher(None, Place::Tab);
                None
            };
            draw(&mut a);
            match target {
                "all" => {
                    let r = strip_hit(&a, &StripHit::Grid).unwrap();
                    click_at(&mut a, r, MouseButton::Left);
                    assert!(a.tile_all, "settings: {settings}: All tiles them");
                }
                "tab" => {
                    let r = strip_hit(&a, &StripHit::Session(other)).unwrap();
                    click_at(&mut a, r, MouseButton::Left);
                    assert_eq!(a.focused(), Some(other), "settings: {settings}");
                }
                _ => {
                    let (r, session) = a.side_hits.iter().find_map(|(r, h)| {
                        let SideHit::Row(i) = h else { return None };
                        let crate::sidebar::Row::Live { info, .. } = a.rows().get(*i)?.clone() else { return None };
                        Some((*r, info.pane))
                    }).expect("a live session row");
                    click_at(&mut a, r, MouseButton::Left);
                    assert_eq!(a.focused(), Some(session));
                }
            }
            assert!(!a.overlay.is_open());
            if let Some(id) = settings_id { assert!(!a.panes.contains_key(&id), "Settings closes on navigation"); }
            assert_eq!(sessions, a.panes.iter().filter(|(_, p)| p.is_terminal()).map(|(id, _)| *id).collect(), "navigation keeps every session");
        }
    }
}

#[test]
fn hovering_a_session_tab_shows_a_close_that_asks_first() {
    use super::project_tabs::StripHit;
    let mut a = app(true);
    a.sidebar = false;
    a.show_tab(super::project_tabs::StripTab::Project(tab_key(&a, "bro-cli-v2")));
    let busy = a.session_tabs().into_iter().find(|t| t.working).unwrap().id;
    draw(&mut a);
    let tab = strip_hit(&a, &StripHit::Session(busy)).unwrap();
    let close = strip_hit(&a, &StripHit::Close(busy)).expect("room for the × is kept");
    assert!(tab.x <= close.x && close.right() <= tab.right(), "the × sits inside its tab");
    let strip = |a: &mut App| strip_line(a).chars().skip(a.strip.x as usize).take(a.strip.width as usize).collect::<String>();
    assert!(!strip(&mut a).contains('×'), "hidden until you hover");
    a.hover = ratatui::layout::Position { x: tab.x + 1, y: tab.y };
    assert_eq!(strip(&mut a).matches('×').count(), 1, "only the hovered tab shows it");
    let before = a.session_tabs().len();
    click_at(&mut a, close, MouseButton::Left);
    let Overlay::Confirm(c) = &a.overlay else { panic!("closing a working session asks first") };
    assert!(c.text.starts_with("close"), "{}", c.text);
    assert_eq!(a.session_tabs().len(), before, "nothing closes before you confirm");
}

#[test]
fn history_steps_back_through_grids_and_held_edges_stay_with_their_grid() {
    use super::project_tabs::StripTab;
    let mut a = app(true);
    let bro = tab_key(&a, "bro-cli-v2");
    a.show_tab(StripTab::Project(bro.clone()));
    a.after_events();
    a.show_tab(StripTab::All);
    a.after_events();
    let pane = a.stack[0];
    a.locks.push(crate::priority::Lock { pane, ax: 0, far: true, at: 20 });
    a.navigate(true);
    assert_eq!(a.tile_project.as_deref(), Some(bro.as_str()), "back: the project's grid");
    a.after_events();
    assert!(a.locks.is_empty(), "All's held edge isn't this grid's");
    a.navigate(false);
    assert!(a.tile_all && a.tile_project.is_none(), "forward: All again");
    a.after_events();
    assert_eq!(a.locks.len(), 1, "with its held edge");
}

#[test]
fn the_palette_bridge_and_orchestrator_pick_what_the_tabs_list() {
    use super::project_tabs::StripTab;
    let mut a = app(true);
    let gains = tab_key(&a, "justgains");
    a.run_palette(crate::palette::Cmd::Tiles(Some(gains.clone())));
    assert_eq!(a.showing_tab(), Some(StripTab::Project(gains.clone())));
    let root = crate::services::demo::root().join("bro-cli-v2");
    a.bridge_command(bro_bridge::BridgeCommand::Tile { project: Some(root) });
    assert_eq!(a.showing_tab(), Some(StripTab::Project(tab_key(&a, "bro-cli-v2"))));
    a.bridge_command(bro_bridge::BridgeCommand::Tile { project: None });
    assert_eq!(a.showing_tab(), Some(StripTab::All));
    assert_eq!(a.scope, StripTab::All);

    // the phone's order and names
    let term_key = tab_key(&a, "terminal");
    a.svc.update(|st| st.bridge.projects = vec![crate::services::ClientProject { key: term_key.clone(), name: Some("Shells".into()), order: Some(0) }]);
    let tabs = a.project_tabs();
    assert_eq!((tabs[0].key.as_str(), tabs[0].name.as_str()), (term_key.as_str(), "Shells"));

    // the orchestrators: listed on their own
    land_orchestrator(&mut a);
    let boss = a.orchestrator_pane().unwrap();
    a.show_tab(StripTab::Orchestrator);
    assert_eq!(a.visible(), vec![boss]);
    assert_eq!(a.showing_tab(), Some(StripTab::Orchestrator));
    assert_eq!(a.scope, StripTab::Orchestrator);
    assert!(strip_line(&mut a).contains("Orchestrator"));

    // the palette goes to a session
    let one = session_in(&a, "justgains");
    a.run_palette(crate::palette::Cmd::Session(one));
    assert_eq!(a.visible(), vec![one]);
}

#[test]
fn the_strip_shows_a_projects_sessions_and_holds_the_minimized_switch() {
    use super::project_tabs::StripHit;
    let mut a = app(false);
    a.open_view("settings");
    draw(&mut a);
    assert_eq!(a.strip.height, 0, "no sessions to list: no tabs");

    let mut a = app(true);
    a.show_tab(super::project_tabs::StripTab::Project(tab_key(&a, "bro-cli-v2")));
    draw(&mut a);
    assert!(strip_hit(&a, &StripHit::Minimized).is_none());
    let id = a.stack[1];
    a.minimize_pane(id);
    draw(&mut a);
    let r = strip_hit(&a, &StripHit::Minimized).expect("the minimized switch moves up with the tabs");
    click_at(&mut a, r, MouseButton::Left);
    assert!(a.show_minimized);
    assert!(strip_hit(&a, &StripHit::New).is_some());
}

#[test]
fn skills_view_answers_the_desktop_apps_clicks() {
    use crate::views::skills::{SkillsView, gui};
    use bro_core::skill_market::Sort;
    let mut a = app(false);
    a.run_act(Act::Skills);
    let id = a.focused().unwrap();
    // the demo's own slice of the catalogue arrives with the first draw
    draw(&mut a);
    let (svc, theme, tx) = (a.svc.clone(), a.theme.clone(), a.tx.clone());
    let mut actions = vec![];
    let mut cx = crate::pane::Cx { id, svc: &svc, theme: &theme, tx: &tx, focused: true, actions: &mut actions };
    let v = a.panes.get_mut(&id).unwrap().as_any_mut().downcast_mut::<SkillsView>().unwrap();
    v.go(crate::views::skills::Page::Discover);
    let total = v.discover_list(&cx).len();
    assert!(total >= 9, "{total}");
    let none = KeyModifiers::NONE;
    let p = bro_gfx::Point::new(0.0, 0.0);
    // a domain chip (Frontend is the second), then All again
    gui::click(v, gui::DOMAIN + 2, p, none, 1, &mut cx);
    assert_eq!(v.domain_slug(), Some("frontend"));
    let frontend = v.discover_list(&cx);
    assert!(!frontend.is_empty() && frontend.len() < total);
    // a sort: A–Z
    gui::click(v, gui::SORT + 2, p, none, 1, &mut cx);
    assert_eq!(v.sort, Sort::Name);
    let names: Vec<String> = v.discover_list(&cx).iter().map(|&i| v.skill(i).unwrap().name.to_lowercase()).collect();
    assert!(names.windows(2).all(|w| w[0] <= w[1]), "{names:?}");
    // a row selects; the wheel scrolls without moving the selection
    gui::click(v, gui::ROW + 1, p, none, 1, &mut cx);
    assert_eq!(v.market.sel, 1);
    gui::wheel(v, None, true, &mut cx);
    assert_eq!(v.market.sel, 1);
    assert!(v.market.scroll > 0);
    // the search field takes the keys; the clear button empties it
    gui::click(v, gui::SEARCH, p, none, 1, &mut cx);
    assert!(v.market.typing);
    for c in "zzzz".chars() {
        v.key(KeyEvent::new(KeyCode::Char(c), none), &mut cx);
    }
    assert_eq!(v.market.query, "zzzz");
    assert!(v.discover_list(&cx).is_empty());
    gui::click(v, gui::CLEAR, p, none, 1, &mut cx);
    assert!(v.market.query.is_empty());
    // installed only: the one the demo picked from Skill Issue
    gui::click(v, gui::MINE, p, none, 1, &mut cx);
    let mine: Vec<String> = v.discover_list(&cx).iter().map(|&i| v.skill(i).unwrap().name.clone()).collect();
    assert!(v.mine && mine == ["react-best-practices"], "{mine:?}");
}

#[test]
fn skills_view_lists_installed_skills_by_source_and_project() {
    use crate::views::skills::{Page, SkillsView};
    let mut a = app(false);
    let project = crate::services::demo::root().join("bro-cli-v2");
    a.svc.set_projects(vec![crate::services::KnownProject { key: "bro-cli-v2".into(), name: "bro-cli-v2".into(), root: project.clone() }]);
    a.run_act(Act::Skills);
    let id = a.focused().unwrap();
    // Installed: every skill, grouped by where it came from; the pages down the left with what each holds
    let s = shot(&mut a, "skills-installed");
    for want in ["SKILLS", "Installed", "Discover", "bro", "t3dotgg/tstack", "Skill Issue", "Yours", "Codex", "bro-cli-v2", "+ add repo", "Bundled with bro", "From Skill Issue", "Built into Codex", "In bro-cli-v2", "full-send", "react-best-practices", "release"] {
        assert!(s.contains(want), "{want}\n{s}");
    }
    // search: only what matches
    key(&mut a, KeyCode::Char('/'), KeyModifiers::NONE);
    for c in "council".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains("/ council") && s.contains("Trigger this if the user says 'council'") && !s.contains("full-send"), "{s}");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    // the project's page: its own skills, then the ones every project gets
    fn view(a: &mut App, id: PaneId) -> &mut SkillsView {
        a.panes.get_mut(&id).unwrap().as_any_mut().downcast_mut::<SkillsView>().unwrap()
    }
    view(&mut a, id).go(Page::Project(project.clone()));
    let s = draw(&mut a);
    let (own, everywhere) = (s.find("In this project").unwrap(), s.find("Everywhere").unwrap());
    assert!(own < s.find("release ").unwrap() && s.find("release ").unwrap() < everywhere && s.contains("snapshot-tests") && !s.contains("expo-deploy"), "{s}");
    // tab: on through the pages; bro's own with their switches
    view(&mut a, id).go(Page::Bro);
    let s = draw(&mut a);
    assert!(s.contains("bro-open") && s.contains("● on") && s.contains("JustImagine") && s.contains("write ›"), "{s}");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE); // bro-open: off
    assert!(!a.svc.settings().skills.bro_open);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().skills.bro_open);
    // add a repo: not one yet, then a real one, whose page it shows
    key(&mut a, KeyCode::Char('a'), KeyModifiers::NONE);
    for c in "not a repo".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    let s = draw(&mut a);
    assert!(s.contains("ADD A REPO") && s.contains("› not a repo▏") && s.contains("not a repo yet"), "{s}");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(a.svc.settings().skills.repos.len(), 2);
    key(&mut a, KeyCode::Char('u'), KeyModifiers::CONTROL);
    for c in "https://github.com/anthropics/skills".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    assert!(draw(&mut a).contains("✓ anthropics/skills"));
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.svc.settings().skills.repos.contains(&"anthropics/skills".to_string()));
    assert_eq!(view(&mut a, id).page, Page::Repo("anthropics/skills".into()));
    let s = draw(&mut a);
    assert!(s.contains("ANTHROPICS/SKILLS") && s.contains("not pulled yet") && !s.contains("ADD A REPO"), "{s}");
    // w on a repo's page: how to stop watching it; enter stops (nothing was installed from it to keep or disable)
    key(&mut a, KeyCode::Char('w'), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains("Stop watching anthropics/skills?") && s.contains("› Stop watching"), "{s}");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!a.svc.settings().skills.repos.contains(&"anthropics/skills".to_string()));
    assert_eq!(view(&mut a, id).page, Page::Installed);
    // a skill installed from Skill Issue: d disables it (the demo moves nothing), and its repo stays watched
    view(&mut a, id).go(Page::Picks);
    assert!(draw(&mut a).contains("react-best-practices"));
    key(&mut a, KeyCode::Char('d'), KeyModifiers::NONE);
    assert_eq!(a.svc.settings().skills.repos.len(), 2);
    // tstack is featured on Discover, and watched in the demo already
    view(&mut a, id).go(Page::Discover);
    let s = draw(&mut a);
    assert!(s.contains("★ tstack") && s.contains("✓ watching"), "{s}");
}

#[test]
fn skills_view_lists_the_marketplace_by_domain_search_and_sort() {
    use bro_core::skill_market::{Catalog, MarketSkill, Metric};
    let skill = |id: &str, name: &str, domain: (&str, &str), kind: &str, value: Option<f64>, link: &str| MarketSkill {
        id: id.into(),
        name: name.into(),
        domain: domain.1.into(),
        domain_slug: domain.0.into(),
        niche: Some("General".into()),
        use_case: format!("what {name} does"),
        creator: "someone".into(),
        link: link.into(),
        metric: Metric { kind: kind.into(), value },
        link_verified: true,
        ..Default::default()
    };
    let catalog = Catalog {
        skills: vec![
            skill("design-taste", "taste-skill", ("design", "Design"), "stars", Some(41_400.0), "https://github.com/Leonxlnx/taste-skill"),
            skill("frontend-react", "react-best-practices", ("frontend", "Frontend"), "installs", Some(694_000.0), "https://github.com/vercel-labs/agent-skills/tree/main/skills/react-best-practices"),
            skill("finance-none", "ledger", ("finance", "Finance"), "none", None, "https://example.com/ledger"),
        ],
        clicks: [("design-taste".to_string(), 2670u64), ("finance-none".to_string(), 9000)].into(),
    };
    let mut a = app(false);
    a.run_act(Act::Skills);
    let id = a.focused().unwrap();
    assert_eq!(a.panes[&id].view(), Some("skills"));
    a.panes.get_mut(&id).unwrap().as_any_mut().downcast_mut::<crate::views::skills::SkillsView>().unwrap().catalog = Some(catalog);
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE); // Installed, then Discover
    let s = shot(&mut a, "skills");
    assert!(s.contains("SKILLS") && s.contains("3 agent skills") && s.contains("All 3") && s.contains("41.4k stars") && s.contains("694k installs") && s.contains("2.7k clicks"), "{s}");
    // ranked: the two with numbers lead, the one without follows; the selected one's source shows below
    let order = |s: &str| ["taste-skill", "react-best-practices", "ledger"].map(|n| s.find(&format!("{n} ")).unwrap_or(usize::MAX));
    let o = order(&s);
    assert!(o[2] > o[0] && o[2] > o[1], "{s}");
    assert!(s.contains("from Leonxlnx/taste-skill"), "{s}");
    // most clicked puts the finance one first
    key(&mut a, KeyCode::Char('s'), KeyModifiers::NONE);
    let s = draw(&mut a);
    let o = order(&s);
    assert!(s.contains("sort most clicked") && o[2] < o[0] && o[0] < o[1], "{s}");
    // the Frontend tab (2) shows just that one, picked from its repo's folder
    key(&mut a, KeyCode::Char('2'), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains("react-best-practices") && !s.contains("taste-skill  ") && s.contains("vercel-labs/agent-skills › skills/react-best-practices"), "{s}");
    // search across all of them
    key(&mut a, KeyCode::Char('0'), KeyModifiers::NONE);
    key(&mut a, KeyCode::Char('/'), KeyModifiers::NONE);
    for c in "ledg".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    let s = draw(&mut a);
    assert!(s.contains("/ ledg") && s.contains("ledger") && !s.contains("react-best-practices"), "{s}");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    // nothing installed from here yet
    key(&mut a, KeyCode::Char('f'), KeyModifiers::NONE);
    assert!(draw(&mut a).contains("nothing installed from here yet"));
}

/// The Skills view in the demo with bro-cli-v2 in the sidebar, on `page`: the app and the view's pane.
fn skills_on(page: crate::views::skills::Page) -> (App, PaneId) {
    let mut a = app(false);
    let project = crate::services::demo::root().join("bro-cli-v2");
    a.svc.set_projects(vec![crate::services::KnownProject { key: "bro-cli-v2".into(), name: "bro-cli-v2".into(), root: project }]);
    a.run_act(Act::Skills);
    let id = a.focused().unwrap();
    draw(&mut a);
    skills_view(&mut a, id).go(page);
    (a, id)
}

fn skills_view(a: &mut App, id: PaneId) -> &mut crate::views::skills::SkillsView {
    a.panes.get_mut(&id).unwrap().as_any_mut().downcast_mut::<crate::views::skills::SkillsView>().unwrap()
}

#[test]
fn skills_view_lists_a_watched_repos_skills_to_install_where_you_choose() {
    use crate::views::skills::{MenuAct, Page};
    use bro_core::skill_repos::Target;
    let (mut a, id) = skills_on(Page::Repo("t3dotgg/tstack".into()));
    // watching installs nothing by itself: every skill in it, installed, waiting to be picked, or disabled
    let s = shot(&mut a, "skills-repo");
    // (the last "Installed" and "Disabled" are the groups' headings; the first, the pages down the left)
    let at = |what: &str| if what.starts_with(char::is_uppercase) { s.rfind(what) } else { s.find(what) }.unwrap_or_else(|| panic!("{what}\n{s}"));
    assert!(at("Installed") < at("full-send") && at("Not installed") < at("modernize") && at("Disabled") < at("sol-loop"), "{s}");
    assert!(at("full-send") < at("Not installed") && at("modernize") < at("Disabled"), "{s}");
    assert!(s.contains("9 skills · 5 installed · 1 disabled") && s.contains("5/9") && s.contains("[ ] modernize"), "{s}");
    // tick two of the ones not installed, then choose where they go: everywhere, or the project
    for _ in 0..5 {
        key(&mut a, KeyCode::Char('j'), KeyModifiers::NONE);
    }
    key(&mut a, KeyCode::Char(' '), KeyModifiers::NONE);
    key(&mut a, KeyCode::Char('j'), KeyModifiers::NONE);
    key(&mut a, KeyCode::Char(' '), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains("2 ticked: leaving-pr-comments and modernize") && s.contains("[x] modernize"), "{s}");
    key(&mut a, KeyCode::Char('p'), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains("Install 2 skills") && s.contains("Install everywhere") && s.contains("Or into a project") && s.contains("bro-cli-v2"), "{s}");
    let v = skills_view(&mut a, id);
    v.menu.as_mut().unwrap().step(1);
    let m = v.menu.clone().unwrap();
    assert!(matches!(&m.items[m.sel].act, Some(MenuAct::Install { names, target: Target::Project(_), .. }) if names == &["leaving-pr-comments", "modernize"]), "{m:?}");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let v = skills_view(&mut a, id);
    assert!(v.menu.is_none() && v.ticked.is_empty());
    // an installed one's menu: open it, its folder, the project it isn't in yet, disable it
    key(&mut a, KeyCode::Char('g'), KeyModifiers::NONE);
    key(&mut a, KeyCode::Char('m'), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains("Open SKILL.md") && s.contains("Show folder") && s.contains("Also into a project") && s.contains("Disable") && s.contains("Open on GitHub"), "{s}");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(skills_view(&mut a, id).menu.is_none());
    // the disabled one: x asks before it deletes it for good
    key(&mut a, KeyCode::Char('G'), KeyModifiers::NONE);
    key(&mut a, KeyCode::Char('x'), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.contains("Delete sol-loop for good?") && s.contains("Delete forever") && s.contains("its copy in"), "{s}");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
}

#[test]
fn skills_view_lists_a_repos_families_under_their_headings_to_tick_together() {
    use crate::views::skills::{Entry, Page, SkillsView};
    use bro_core::skill_repos::{RepoSkill, RepoSkills};
    const SPEC: &str = "scenario-labs/skills";
    let (mut a, id) = skills_on(Page::Installed);
    // scenario-labs/skills as bro lists it: skills of its own, and families of them in category folders
    let skill = |group: &str, name: &str| RepoSkill { name: name.into(), description: Some(format!("{name} does its part")), dir: bro_core::skill_repos::cache_dir(SPEC).join(name), group: group.into() };
    let found = vec![
        skill("dcc/blender", "scenario-blender-animation"),
        skill("dcc/blender", "scenario-blender-expert"),
        skill("game-engines/godot", "scenario-godot-expert"),
        skill("", "scenario-image-gen"),
    ];
    a.svc.update(|st| {
        st.settings.skills.repos.push(SPEC.into());
        st.skills.repos.insert(SPEC.into(), crate::services::skills::RepoState { skills: Some(RepoSkills { commit: Some("1a2b3c4".into()), skills: found.iter().map(|f| f.name.clone()).collect(), found, taken: vec![] }), ..Default::default() });
    });
    skills_view(&mut a, id).go(Page::Repo(SPEC.into()));
    let s = draw(&mut a);
    // each family under its heading, those kept with the rest first
    let at = |what: &str| s.find(what).unwrap_or_else(|| panic!("{what}\n{s}"));
    assert!(at("Skills ") < at("scenario-image-gen") && at("scenario-image-gen") < at("dcc › blender") && at("dcc › blender") < at("scenario-blender-animation") && at("game-engines › godot") < at("scenario-godot-expert"), "{s}");
    let (theme, svc, tx) = (a.theme.clone(), a.svc.clone(), a.tx.clone());
    let mut actions = vec![];
    let c = crate::pane::Cx { id, theme: &theme, svc: &svc, tx: &tx, actions: &mut actions, focused: true };
    let v = skills_view(&mut a, id);
    let families: Vec<Entry> = v.installed_list(&c).into_iter().filter(|e| matches!(e, Entry::Family(_))).collect();
    assert_eq!(families, [Entry::Family(String::new()), Entry::Family("dcc/blender".into()), Entry::Family("game-engines/godot".into())]);
    assert_eq!((SkillsView::family_label("dcc/blender"), SkillsView::family_label("")), ("dcc › blender".to_string(), "Skills".to_string()));
    // a family's Tick all ticks its skills that aren't installed, and again unticks them
    v.tick_family("dcc/blender", &c);
    assert_eq!(v.ticked, ["scenario-blender-animation", "scenario-blender-expert"]);
    v.tick_family("game-engines/godot", &c);
    v.tick_family("dcc/blender", &c);
    assert_eq!(v.ticked, ["scenario-godot-expert"]);
}

#[test]
fn skills_view_keeps_disabled_skills_to_enable_or_delete_with_the_mouse() {
    use crate::views::skills::Page;
    let (mut a, id) = skills_on(Page::Disabled);
    let s = shot(&mut a, "skills-disabled");
    assert!(s.contains("DISABLED") && s.contains("2 skills out of your agents' reach") && s.contains("old-release-notes") && s.contains("sol-loop") && s.contains("days ago"), "{s}");
    assert!(s.contains("kept in") && s.contains("disabled-skills") && s.contains("e enables it, x deletes it for good"), "{s}");
    // a right-click on a row: its menu, there
    let cell = |s: &str, what: &str| s.lines().enumerate().find_map(|(y, l)| l.find(what).map(|x| (l[..x].chars().count() as u16 + 2, y as u16))).unwrap_or_else(|| panic!("{what}\n{s}"));
    let (x, y) = cell(&s, "sol-loop  ");
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Right), column: x, row: y, modifiers: KeyModifiers::NONE });
    let s = draw(&mut a);
    assert!(skills_view(&mut a, id).installed.sel == 1 && s.contains("› Enable") && s.contains("Delete forever"), "{s}");
    // a click on "Delete forever" asks once more; a click beside the menu (the view's own title) closes it
    let (x, y) = cell(&s, "Delete forever");
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE });
    assert!(draw(&mut a).contains("Again to confirm"));
    let (x, y) = cell(&s, " SKILLS");
    a.mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: x, row: y, modifiers: KeyModifiers::NONE });
    assert!(skills_view(&mut a, id).menu.is_none());
}

#[test]
fn skills_view_menus_open_where_the_desktop_app_is_right_clicked() {
    use crate::views::skills::{Page, gui};
    let (mut a, id) = skills_on(Page::Discover);
    let (svc, theme, tx) = (a.svc.clone(), a.theme.clone(), a.tx.clone());
    let mut actions = vec![];
    let mut cx = crate::pane::Cx { id, svc: &svc, theme: &theme, tx: &tx, focused: true, actions: &mut actions };
    let v = skills_view(&mut a, id);
    let p = bro_gfx::Point::new(320.0, 240.0);
    // a right-click on a row selects it and opens its menu where it was clicked
    gui::context(v, gui::ROW + 2, p, &mut cx);
    assert_eq!(v.market.sel, 2);
    let m = v.menu.clone().expect("its menu");
    assert_eq!(m.at, Some((320.0, 240.0)));
    assert!(m.items.iter().any(|i| i.label.contains("Skill Issue")), "{m:?}");
    // a click beside it closes it; one on an item runs it
    gui::click(v, gui::MENU_OUT, p, KeyModifiers::NONE, 1, &mut cx);
    assert!(v.menu.is_none());
    gui::context(v, gui::ROW + 2, p, &mut cx);
    let page = v.menu.as_ref().unwrap().items.iter().position(|i| i.label.contains("Skill Issue")).unwrap();
    gui::click(v, gui::MENU + page, p, KeyModifiers::NONE, 1, &mut cx);
    assert!(v.menu.is_none());
    // a right-click on nothing in particular opens nothing
    gui::context(v, gui::SEARCH, p, &mut cx);
    assert!(v.menu.is_none());
}

#[test]
fn a_skill_description_over_several_lines_stays_on_its_row() {
    use crate::views::skills::Page;
    let (mut a, _) = skills_on(Page::Yours);
    let s = draw(&mut a);
    // its row: the start of it, on one line
    let row = s.lines().find(|l| l.contains("higgsfield-generate")).unwrap_or_else(|| panic!("{s}"));
    assert!(row.contains("Generate images/videos/3D assets"), "{row}");
    // selected, its details carry on: the lines its SKILL.md wraps join into one, nothing spills under it
    key(&mut a, KeyCode::Char('j'), KeyModifiers::NONE);
    let s = draw(&mut a);
    assert!(s.lines().any(|l| l.contains("via Higgsfield AI. Defaults: GPT Image 2")), "{s}");
    assert!(!s.lines().any(|l| ["GPT Image 2", "Nano Banana", "Use when:"].iter().any(|w| l.contains(&format!("│  {w}")) || l.contains(&format!("│ {w}")))), "{s}");
}

#[test]
fn sounds_view_switches_sounds_moments_and_harnesses_without_touching_disk_in_the_demo() {
    let mut a = app(false);
    a.run_act(Act::Sounds);
    let id = a.focused().unwrap();
    assert_eq!(a.panes[&id].view(), Some("sounds"));
    let s = shot(&mut a, "sounds");
    assert!(s.contains("SOUNDS") && s.contains("disabled") && s.contains("peonping.com") && s.contains("Claude Code") && s.contains("installed (0)"), "{s}");
    key(&mut a, KeyCode::Char('s'), KeyModifiers::NONE);
    assert!(a.svc.settings().peon.on);
    assert!(draw(&mut a).contains("SOUNDS   enabled"));
    key(&mut a, KeyCode::Char('x'), KeyModifiers::NONE); // Codex off
    assert!(!a.svc.settings().peon.codex && a.svc.settings().peon.claude);
    key(&mut a, KeyCode::Char('3'), KeyModifiers::NONE); // "task done" off
    assert!(draw(&mut a).contains("Codex: off"));
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    assert!(draw(&mut a).contains("browse"));
    key(&mut a, KeyCode::Char('/'), KeyModifiers::NONE);
    for c in "zel".chars() {
        key(&mut a, KeyCode::Char(c), KeyModifiers::NONE);
    }
    assert!(draw(&mut a).contains("/ zel"));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    key(&mut a, KeyCode::Char('s'), KeyModifiers::NONE);
    assert!(!a.svc.settings().peon.on);
}

#[test]
fn a_lead_lists_its_teammates_in_the_sidebar_and_opens_its_team_board() {
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    let line = serde_json::json!({"type":"assistant","timestamp":"2026-10-02T10:00:00Z","sessionId":"0b6e3c1e-0000-4000-8000-0000000000bb","message":{"id":"m1","content":[{"type":"text","text":"Spawning the team."}]}});
    let (id, _) = insight_pane(&mut a, dir.path(), &[line], Activity::Working);
    let worker = a.panes[&id].as_term_ref().unwrap().insights_handle().unwrap().clone();
    // a team of the lead alone shows nothing
    worker.set_team(Some(bro_core::agent_teams::Team { members: vec![crate::team_board::tests::team().members[0].clone()], ..Default::default() }));
    a.after_events();
    assert!(a.live_infos().iter().all(|l| l.team.is_none()) && a.svc.live_teams().is_empty());
    worker.set_team(Some(crate::team_board::tests::team()));
    a.after_events();
    let screen = draw(&mut a);
    assert!(screen.contains("1 of 2 working") && screen.contains("researcher") && screen.contains("auditor") && screen.contains("1/4"), "the team under its lead:\n{screen}");
    assert!(a.side_hits.iter().any(|(_, h)| matches!(h, SideHit::Team(p) if *p == id)), "a click on the team opens its board");
    assert_eq!(a.svc.live_teams().len(), 1, "the settings list it");

    // prefix M: members, then the tasks lane by lane, kept live
    a.side_focus = false;
    a.run_act(Act::Team);
    assert!(matches!(&a.overlay, Overlay::Team(v) if v.pane == id && v.sel == 1), "on the first teammate");
    let screen = draw(&mut a);
    assert!(screen.contains("TEAMMATES") && screen.contains("in progress") && screen.contains("Audit token handling") && screen.contains("after #2"), "{screen}");
    worker.set_team(None);
    let screen = draw(&mut a);
    assert!(screen.contains("no team"), "{screen}");
    // s: agent teams in the settings
    key(&mut a, KeyCode::Char('s'), KeyModifiers::NONE);
    assert!(!a.overlay.is_open());
    let settings = a.focused().and_then(|f| a.panes.get(&f)).and_then(|p| p.view());
    assert_eq!(settings, Some("settings"));
    let screen = draw(&mut a);
    assert!(screen.contains("Agent teams") && screen.contains("Teammate model"), "{screen}");
}

#[test]
fn focus_claude_shows_and_changes_the_banner_model_before_a_transcript_exists() {
    use crate::focus::MenuKind;
    use crate::panes::term::Term;
    let mut a = app(true);
    let id = a.focused().unwrap();
    let mut meta = term_of(&mut a, id).meta.clone();
    meta.model = None;
    let banner = "\r\n ▐▛███▜▌   Claude Code v2.1.312\r\n ▝▜█████▛▘  Opus 5.5 · Claude Max\r\n   ▘▘ ▝▝    F:\\project\r\n\r\n❯ ";
    a.panes.insert(id, Box::new(Term::fixed(meta, banner, a.svc.clone())));
    a.focus.on = true;
    assert!(term_of(&mut a, id).insights().is_none());
    assert_eq!(a.focus_running_on(id).0.as_deref(), Some("Opus 5.5"));
    a.focus_toggle_menu(id, MenuKind::Model);
    let rows = a.focus_menu_rows(id, MenuKind::Model);
    assert!(rows.iter().any(|r| r.label == "Opus 5.5" && r.current));
    let sonnet = rows.iter().position(|r| r.label == "Sonnet 5.5").unwrap();
    a.focus_pick(id, MenuKind::Model, sonnet);
    assert_eq!(a.focus_running_on(id).0.as_deref(), Some("claude-sonnet-5-5"));
    term_of(&mut a, id).flush_outbox();
    assert!(String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap().starts_with("/model claude-sonnet-5-5"));
    // A new agent with no banner or model metadata still has a working picker.
    let mut meta = term_of(&mut a, id).meta.clone();
    meta.model = None;
    a.panes.insert(id, Box::new(Term::fixed(meta, "❯ ", a.svc.clone())));
    a.focus.drafts.remove(&id);
    assert_eq!(a.focus_running_on(id).0, None);
    a.focus_toggle_menu(id, MenuKind::Model);
    assert!(a.focus.drafts[&id].menu.is_some());
    assert!(a.focus_menu_rows(id, MenuKind::Model).iter().all(|r| !r.current));
}

#[test]
fn focus_mode_goes_back_from_a_subagent_with_esc_or_a_message_without_stopping_the_session() {
    let mut a = app(true);
    a.focus.on = true;
    let id = a.focused().unwrap();
    term_of(&mut a, id).set_demo_transcript(&crate::services::demo::conversation(0).unwrap());
    term_of(&mut a, id).set_demo_subagents(crate::services::demo::subagents(0));
    term_of(&mut a, id).demo_activity = Some(Activity::Working);
    let subagents = term_of(&mut a, id).insights().and_then(|s| s.subagents).unwrap();
    assert_eq!(subagents.iter().map(|s| s.call.as_str()).collect::<Vec<_>>(), ["a1", "a2", "n1"]);
    // esc from a subagent goes back to the conversation, and never reaches the working session
    a.focus.show_subagent(id, Some("a2".into()));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!a.focus.subagent.contains_key(&id));
    term_of(&mut a, id).flush_outbox();
    assert!(term_of(&mut a, id).sent.is_empty(), "esc from a subagent's view mustn't interrupt the session");
    // the next esc, back in the conversation, stops it as before
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    term_of(&mut a, id).flush_outbox();
    assert_eq!(std::mem::take(&mut term_of(&mut a, id).sent), b"\x1b");
    // what you send from a subagent's view goes to the session, and back to its conversation, where it shows
    a.focus.show_subagent(id, Some("a2".into()));
    a.focus.draft(id).area.set_text("also check the proxy restart");
    a.focus_submit(id);
    assert!(!a.focus.subagent.contains_key(&id));
    term_of(&mut a, id).flush_outbox();
    assert!(String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap().contains("also check the proxy restart"));
    // a closed session forgets which subagent it showed
    a.focus.show_subagent(id, Some("a1".into()));
    a.focus.retain(|_| false);
    assert!(a.focus.subagent.is_empty());
}

#[test]
fn focus_clear_drops_old_pending_messages_and_keeps_the_next_prompt_and_draft() {
    let mut a = app(true);
    let id = a.focused().unwrap();
    let old = "11111111-1111-4111-8111-111111111111";
    let fresh = "22222222-2222-4222-8222-222222222222";
    let transcript = |session| serde_json::json!({"type":"assistant","sessionId":session,"message":{"model":"claude-sonnet-5-5","content":[{"type":"text","text":"Previous reply"}]}}).to_string();
    term_of(&mut a, id).set_demo_transcript(&transcript(old));
    term_of(&mut a, id).demo_activity = Some(Activity::Idle);
    a.focus.draft(id).area.set_text("An old pending message");
    a.focus_submit(id);
    assert_eq!(a.focus.drafts[&id].sent.len(), 1);
    a.focus.draft(id).area.set_text("/clear");
    a.focus_submit(id);
    assert!(a.focus.drafts[&id].sent.is_empty(), "neither the old message nor /clear should linger");
    term_of(&mut a, id).flush_outbox();
    let sent = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert!(sent.contains("/clear") && sent.ends_with('\r'));
    a.focus.draft(id).area.set_text("The next prompt");
    a.focus_submit(id);
    a.focus.draft(id).area.set_text("Keep this draft");
    let picture = std::env::temp_dir().join("focus-clear.png");
    a.focus_attach(id, vec![picture.clone()]);
    term_of(&mut a, id).set_demo_transcript(&serde_json::json!({"type":"system","sessionId":fresh}).to_string());
    a.after_events();
    let d = &a.focus.drafts[&id];
    assert_eq!(d.session.as_deref(), Some(fresh));
    assert_eq!(d.sent.len(), 1);
    assert_eq!(d.sent[0].text, "The next prompt");
    assert_eq!(d.sent[0].after, 0, "the next prompt starts in the fresh conversation");
    assert!(d.area.text().contains("Keep this draft"));
    assert_eq!(d.attachments[0].path, picture);
    assert_eq!(a.focus_running_on(id).0.as_deref(), Some("claude-sonnet-5-5"));
    // A reset from the terminal also drops old optimistic messages.
    term_of(&mut a, id).set_demo_transcript(&transcript(old));
    a.after_events();
    assert!(a.focus.drafts[&id].sent.is_empty());
    assert!(a.focus.drafts[&id].area.text().contains("Keep this draft"));
    // Restarting the pane must not reuse the previous agent's model.
    let mut meta = term_of(&mut a, id).meta.clone();
    meta.sid = "restarted-session".into();
    meta.model = Some("claude-haiku-5-5".into());
    a.panes.insert(id, Box::new(crate::panes::term::Term::fixed(meta, "❯ ", a.svc.clone())));
    a.after_events();
    assert_eq!(a.focus_running_on(id).0.as_deref(), Some("claude-haiku-5-5"));
    assert!(a.focus.drafts[&id].area.text().contains("Keep this draft"));
}

#[test]
fn focus_mode_sends_pictures_where_they_were_and_switches_models_in_both_agents() {
    use crate::focus::{MenuKind, visible};
    let none = KeyModifiers::NONE;
    let mut a = app(true);
    a.focus.on = true;
    let id = a.focused().unwrap();
    let sent = |a: &mut App, id| {
        term_of(a, id).flush_outbox();
        String::from_utf8(std::mem::take(&mut term_of(a, id).sent)).unwrap()
    };
    term_of(&mut a, id).demo_activity = Some(Activity::Idle);
    // a picture pasted mid-sentence holds its place with a token you don't see, and goes there, on its own
    for c in "compare ".chars() {
        key(&mut a, KeyCode::Char(c), none);
    }
    let shot = std::env::temp_dir().join("bro-focus-shot.png");
    a.focus_attach(id, vec![shot.clone()]);
    for c in " with the docs".chars() {
        key(&mut a, KeyCode::Char(c), none);
    }
    assert_eq!(visible(a.focus.drafts[&id].area.text()), "compare  with the docs");
    // backspace over its place takes the letter before it: the picture stays, its place now at the end
    for _ in 0.." with the docs".len() + 1 {
        key(&mut a, KeyCode::Backspace, none);
    }
    assert_eq!(visible(a.focus.drafts[&id].area.text()), "compare", "the last one took the hidden place and the space before it");
    assert_eq!(a.focus.drafts[&id].attachments.len(), 1);
    for c in " with the docs".chars() {
        key(&mut a, KeyCode::Char(c), none);
    }
    key(&mut a, KeyCode::Enter, none);
    let out = sent(&mut a, id);
    let path = shot.to_string_lossy();
    let (words, picture) = (out.find("compare with the docs").expect("the words"), out.find(&*path).expect("the picture"));
    assert!(words < picture && out.ends_with('\r'), "{out:?}");
    assert_eq!(a.focus.drafts[&id].sent[0].pictures, [shot.clone()]);
    assert!(a.focus.drafts[&id].attachments.is_empty());
    // `/` lists the commands: tab completes, esc closes the list before it clears the box
    for c in "/comp".chars() {
        key(&mut a, KeyCode::Char(c), none);
    }
    assert_eq!(a.focus_command_rows(id).first().map(|c| c.name.as_str()), Some("compact"));
    key(&mut a, KeyCode::Tab, none);
    assert_eq!(a.focus.drafts[&id].area.text(), "/compact ", "it takes more after it");
    assert!(a.focus_command_rows(id).is_empty(), "the list goes once there's a space");
    key(&mut a, KeyCode::Esc, none);
    for c in "/mo".chars() {
        key(&mut a, KeyCode::Char(c), none);
    }
    assert!(!a.focus_command_rows(id).is_empty());
    key(&mut a, KeyCode::Esc, none);
    assert!(a.focus_command_rows(id).is_empty() && a.focus.drafts[&id].area.text() == "/mo", "esc closes the list first");
    key(&mut a, KeyCode::Esc, none);
    assert_eq!(a.focus.drafts[&id].area.text(), "");
    // Claude Code: the model and thinking switch at once, and show before the transcript says so
    a.focus_toggle_menu(id, MenuKind::Model);
    let rows = a.focus_menu_rows(id, MenuKind::Model);
    assert!(rows.iter().any(|r| r.label == "Opus 5.5" && r.detail.is_some()));
    let sonnet = rows.iter().position(|r| r.label == "Sonnet 5.5").unwrap();
    key(&mut a, KeyCode::Down, none);
    assert_eq!(a.focus.drafts[&id].menu.as_ref().map(|m| m.sel), Some(1), "the keys move in the open list");
    a.focus_pick(id, MenuKind::Model, sonnet);
    assert!(a.focus.drafts[&id].menu.is_none());
    assert!(sent(&mut a, id).starts_with("/model claude-sonnet-5-5"));
    assert_eq!(a.focus_running_on(id).0.as_deref(), Some("claude-sonnet-5-5"));
    let max = a.focus_menu_rows(id, MenuKind::Thinking).iter().position(|r| r.label == "Max").unwrap();
    a.focus_pick(id, MenuKind::Thinking, max);
    assert!(sent(&mut a, id).starts_with("/effort max"));
    assert_eq!(a.focus_running_on(id), (Some("claude-sonnet-5-5".into()), Some("max".into())));
    // Codex: the same lists; a change it can't take mid-turn waits for the turn to end, then goes as one command
    let cx = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness == Some(bro_core::Harness::Codex))).map(|(id, _)| *id).unwrap();
    let transcript = |version: &str| {
        [
            serde_json::json!({"type":"session_meta","payload":{"cwd":"/x","cli_version":version}}),
            serde_json::json!({"type":"turn_context","payload":{"model":"gpt-5.2-codex","effort":"high"}}),
        ]
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("
")
    };
    term_of(&mut a, cx).set_demo_transcript(&transcript("0.165.0"));
    term_of(&mut a, cx).demo_activity = Some(Activity::Working);
    let levels = a.focus_menu_rows(cx, MenuKind::Thinking);
    assert!(levels.iter().any(|r| r.label == "High" && r.current), "{levels:?}");
    let extra = levels.iter().position(|r| r.label == "Extra high").unwrap();
    a.focus_pick(cx, MenuKind::Thinking, extra);
    assert_eq!(sent(&mut a, cx), "", "Codex takes it between turns");
    assert!(a.focus_change_waits(cx));
    assert_eq!(a.focus_running_on(cx).1.as_deref(), Some("xhigh"), "it shows at once all the same");
    term_of(&mut a, cx).demo_activity = Some(Activity::Idle);
    a.after_events();
    assert!(sent(&mut a, cx).starts_with("/model gpt-5.2-codex --reasoning=xhigh"));
    assert!(!a.focus_change_waits(cx));
    // an older Codex has only its own menu: the terminal shows it
    term_of(&mut a, cx).set_demo_transcript(&transcript("0.150.2"));
    a.after_events();
    a.focus_pick(cx, MenuKind::Thinking, 0);
    assert!(sent(&mut a, cx).starts_with("/model") && !a.focus_view(cx));
}

#[test]
fn every_session_switches_its_model_among_what_it_runs_on() {
    use crate::focus::MenuKind;
    let none = KeyModifiers::NONE;
    let mut a = app(true);
    a.focus.on = true;
    let id = a.focused().unwrap();
    term_of(&mut a, id).demo_activity = Some(Activity::Idle);
    // proxy mode: Claude Code on every signed-in Claude login is Claude Code as ever, with its own models
    term_of(&mut a, id).meta.route_id = Some("kshared".into());
    assert!(a.focus_menu_rows(id, MenuKind::Model).iter().any(|r| r.label == "Sonnet 5.5"), "a session through bro's proxy still switches");
    // on an API provider: that provider's models (searched as you type), and Claude Code's thinking levels
    term_of(&mut a, id).launch_spec = Some(bro_core::launch::LaunchSpec {
        harness: bro_core::Harness::Claude,
        profile_id: None,
        provider_id: Some("openrouter".into()),
        model: Some("moonshotai/kimi-k2".into()),
        cwd: std::path::PathBuf::new(),
        resume: None,
        permission: Default::default(),
        browser: Default::default(),
        extra_args: vec![],
        orchestrator: false,
        studio: None,
    });
    term_of(&mut a, id).meta.model = Some("moonshotai/kimi-k2".into());
    let row = |id: &str, name: &str| bro_core::catalogue::ModelRow { id: id.into(), name: name.into(), context: Some(262_144), pricing: None, reasoning: false, created: None };
    let mut listed: Vec<_> = (0..12).map(|i| row(&format!("acme/model-{i}"), &format!("Acme {i}"))).collect();
    listed.push(row("moonshotai/kimi-k2", "Kimi K2"));
    a.svc.update(|st| {
        st.models.insert("openrouter".into(), listed);
    });
    let rows = a.focus_menu_rows(id, MenuKind::Model);
    assert_eq!(rows.len(), 13);
    assert!(rows.iter().any(|r| r.label == "Kimi K2" && r.current && r.detail.as_deref() == Some("moonshotai/kimi-k2 · 262K context")), "{rows:?}");
    a.focus_toggle_menu(id, MenuKind::Model);
    for c in "model-11".chars() {
        key(&mut a, KeyCode::Char(c), none);
    }
    assert_eq!(a.focus_menu_rows(id, MenuKind::Model).iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Acme 11"], "typing narrows the list");
    assert_eq!(a.focus.drafts[&id].area.text(), "", "and doesn't go in the box");
    key(&mut a, KeyCode::Enter, none);
    term_of(&mut a, id).flush_outbox();
    let sent = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert!(sent.starts_with("/model acme/model-11"), "{sent:?}");
    assert_eq!(a.focus_running_on(id).0.as_deref(), Some("acme/model-11"));
    assert!(a.focus_menu_rows(id, MenuKind::Thinking).iter().any(|r| r.label == "Max"));
}

#[test]
fn a_claude_model_anthropic_adds_shows_on_desktop_and_phone_without_a_restart() {
    use crate::focus::MenuKind;
    use bro_bridge::FocusControlChange;
    let mut a = app(true);
    a.focus.on = true;
    let id = a.focused().unwrap();
    term_of(&mut a, id).demo_activity = Some(Activity::Idle);
    let labels = |a: &mut App| a.focus_menu_rows(id, MenuKind::Model).into_iter().map(|r| r.label).collect::<Vec<_>>();
    assert!(labels(&mut a).iter().any(|l| l == "Fable 5.2"), "bro's own list before it has asked");
    // the refresher publishes what Anthropic lists now
    let row = |id: &str, name: &str, created: i64| bro_core::catalogue::ModelRow { id: id.into(), name: name.into(), context: None, pricing: None, reasoning: true, created: Some(created) };
    a.svc.update(|st| {
        st.models.insert("claude".into(), vec![row("claude-fable-5-3", "Claude Fable 5.3", 30), row("claude-opus-5-5", "Claude Opus 5.5", 20), row("claude-fable-5-2", "Claude Fable 5.2", 10)]);
    });
    let now = labels(&mut a);
    assert!(now.iter().any(|l| l == "Fable 5.3") && !now.iter().any(|l| l == "Fable 5.2"), "{now:?}");
    let phone = a.focus_remote_controls(id, None).unwrap();
    assert!(phone["models"].as_array().unwrap().iter().any(|m| m["id"] == "claude-fable-5-3" && m["name"] == "Fable 5.3"), "{phone}");
    a.focus_remote_controls(id, Some(FocusControlChange::Model { value: "claude-fable-5-3".into() })).unwrap();
    a.after_events();
    term_of(&mut a, id).flush_outbox();
    let sent = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert!(sent.starts_with("/model claude-fable-5-3"), "{sent:?}");
}

#[test]
fn mobile_focus_uses_the_login_catalog_before_and_after_a_codex_model_change() {
    use bro_bridge::FocusControlChange;
    use bro_core::catalogue::{Level, ModelChoice};
    let mut a = app(true);
    let id = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness == Some(bro_core::Harness::Codex))).map(|(id, _)| *id).unwrap();
    term_of(&mut a, id).meta.model = None;
    term_of(&mut a, id).set_demo_transcript("");
    let rows = [("deep", vec!["low", "high", "max", "ultra", "persistent"]), ("fast", vec!["low", "high"])]
        .into_iter().map(|(name, levels)| ModelChoice {
            id: name.into(), name: name.into(), detail: None, default_level: Some("low".into()),
            levels: levels.into_iter().map(|l| Level { id: l.into(), detail: None }).collect(),
        }).collect();
    a.focus.lists.lock().models.insert(Default::default(), crate::focus::codex::Catalog::demo(rows));
    let phone = a.focus_remote_controls(id, None).unwrap();
    assert_eq!(phone["defaultModel"], "deep");
    assert_eq!(phone["levels"][4]["id"], "persistent");
    assert_eq!(phone["catalogState"], "ready");
    let think = || Some(FocusControlChange::Thinking { value: "persistent".into() });
    assert_eq!(a.focus_remote_controls(id, think()).unwrap()["effort"], "persistent");
    let next = a.focus_remote_controls(id, Some(FocusControlChange::Model { value: "fast".into() })).unwrap();
    assert_eq!(next["levels"].as_array().unwrap().len(), 2);
    assert_eq!(next["effort"], "low");
    assert!(a.focus_remote_controls(id, think()).is_err());
}

#[test]
fn mobile_focus_controls_keep_a_new_codex_thinking_choice_until_startup_facts_arrive() {
    use bro_bridge::FocusControlChange;
    let mut a = app(true);
    let id = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness == Some(bro_core::Harness::Codex))).map(|(id, _)| *id).unwrap();
    term_of(&mut a, id).meta.model = None;
    term_of(&mut a, id).set_demo_transcript("");
    term_of(&mut a, id).demo_activity = Some(Activity::Idle);
    let initial = a.focus_remote_controls(id, None).unwrap();
    assert!(initial["model"].is_null());
    assert!(initial["levels"].as_array().is_some_and(|levels| levels.iter().any(|l| l["id"] == "high")));
    a.focus.draft(id).area.set_text("Keep this draft");
    let chosen = a.focus_remote_controls(id, Some(FocusControlChange::Thinking { value: "high".into() })).unwrap();
    assert_eq!(chosen["effort"], "high");
    assert_eq!(chosen["pending"], true);
    a.after_events();
    assert!(a.focus_change_waits(id), "a new transcript must not discard the choice");
    term_of(&mut a, id).set_demo_transcript(&[
        serde_json::json!({"type":"session_meta","payload":{"cli_version":"0.165.0"}}),
        serde_json::json!({"type":"turn_context","payload":{"model":"gpt-5.2-codex","effort":"medium"}}),
    ].iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"));
    a.after_events();
    term_of(&mut a, id).flush_outbox();
    let sent = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert!(sent.contains("/model gpt-5.2-codex --reasoning=high"), "{sent:?}");
    assert_eq!(a.focus.drafts[&id].area.text(), "Keep this draft");
    assert!(a.focus_remote_controls(id, Some(FocusControlChange::Thinking { value: "invalid".into() })).is_err());
    assert!(a.focus_remote_controls(id, Some(FocusControlChange::Model { value: "invalid".into() })).is_err());
}

#[test]
fn focus_mode_writes_replies_and_answers_choices_through_the_session() {
    use crate::panes::term::Term;
    let none = KeyModifiers::NONE;
    let mut a = app(true);
    let id = a.focused().unwrap();
    assert_eq!(a.panes[&id].as_term_ref().unwrap().meta.harness, Some(bro_core::Harness::Claude));
    let sent = |a: &mut App, id| String::from_utf8(std::mem::take(&mut term_of(a, id).sent)).unwrap();
    // the terminal UI only says where focus mode is, and its key stays the program's
    a.run_act(Act::Focus);
    assert!(!a.focus.on && !a.focus_view(id));
    key(&mut a, KeyCode::Char('f'), KeyModifiers::ALT);
    assert_eq!(sent(&mut a, id), "\x1bf", "alt+f reaches the session in the terminal UI");
    a.focus.on = true;
    assert!(a.focus_view(id));
    // typing writes the reply box, not the session; enter sends it and clears the box
    for c in "ship it".chars() {
        key(&mut a, KeyCode::Char(c), none);
    }
    assert_eq!(a.focus.drafts[&id].area.text(), "ship it");
    assert_eq!(sent(&mut a, id), "");
    key(&mut a, KeyCode::Enter, none);
    assert!(sent(&mut a, id).contains("ship it"));
    assert_eq!(a.focus.drafts[&id].area.text(), "");
    assert_eq!(a.focus.drafts[&id].sent.len(), 1, "it shows as sent until the transcript has it");
    // up on an empty box brings back what you sent
    key(&mut a, KeyCode::Up, none);
    assert_eq!(a.focus.drafts[&id].area.text(), "ship it");
    key(&mut a, KeyCode::Down, none);
    assert_eq!(a.focus.drafts[&id].area.text(), "");
    // esc stops a working agent; an idle one keeps its own esc (Claude's double-esc menu would open where you
    // can't see it)
    key(&mut a, KeyCode::Esc, none);
    assert_eq!(sent(&mut a, id), "\x1b");
    term_of(&mut a, id).demo_activity = Some(Activity::Idle);
    key(&mut a, KeyCode::Esc, none);
    assert_eq!(sent(&mut a, id), "");
    // a choice on screen: its keys reach the session, text you write never goes into it
    let meta = a.panes[&id].as_term_ref().unwrap().meta.clone();
    let q = a.new_tab(Box::new(Term::fixed(meta, " Do you want to proceed?\r\n ❯ 1. Yes\r\n   2. No\r\n", a.svc.clone())));
    term_of(&mut a, q).demo_activity = Some(Activity::Blocked);
    assert_eq!(a.focus_choice(q).map(|c| c.options.len()), Some(2));
    key(&mut a, KeyCode::Char('2'), none);
    assert_eq!(sent(&mut a, q), "\x1b[B\r");
    key(&mut a, KeyCode::Down, none);
    assert!(sent(&mut a, q).ends_with('B'), "the arrow moves its menu");
    key(&mut a, KeyCode::Char('n'), none);
    key(&mut a, KeyCode::Char('o'), none);
    key(&mut a, KeyCode::Enter, none);
    assert_eq!(sent(&mut a, q), "", "a repeated confirmation must not submit twice or send the draft");
    assert_eq!(a.focus.drafts[&q].area.text(), "no");
    // the question keeps its keys while a reply is drafted
    key(&mut a, KeyCode::Esc, none);
    assert_eq!(sent(&mut a, q), "\x1b");
    assert_eq!(a.focus.drafts[&q].area.text(), "no");
    a.focus.draft(q).area.set_text("");
    // a command that opens its own screen shows the terminal for it; alt+f brings the conversation back
    a.paste("/model");
    assert_eq!(a.focus.drafts[&q].area.text(), "/model", "a paste lands in the box");
    term_of(&mut a, q).demo_activity = Some(Activity::Idle);
    key(&mut a, KeyCode::Enter, none);
    assert!(!a.focus_view(q) && a.focus.on, "this session shows its terminal");
    assert!(sent(&mut a, q).starts_with("/model"), "typed key by key, so its menu takes it");
    a.focus.peek.remove(&q);
    assert!(a.focus_view(q));
    // shells keep their terminal
    let shell = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness.is_none())).map(|(id, _)| *id).unwrap();
    assert!(!a.focus_view(shell));
}

#[test]
fn focus_mode_shows_claude_plan_approval_and_forwards_its_answers() {
    use crate::panes::term::Term;
    let mut a = app(true);
    a.focus.on = true;
    let meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
    let screen = include_str!("../../tests/fixtures/claude-plan-approval.txt").replace('\n', "\r\n");
    let mut term = Term::fixed(meta, &screen, a.svc.clone());
    term.set_screen_status(Some(Activity::Blocked));
    let id = a.new_tab(Box::new(term));
    assert!(a.focus_view(id));
    let c = a.focus_choice(id).expect("the plan approval appears in focus view");
    assert_eq!(c.options.len(), 3);
    assert_eq!(c.options[1].label, "Yes, manually approve edits");
    assert!(term_of(&mut a, id).sent.is_empty(), "showing the plan must not answer it");

    for (code, expected) in [(KeyCode::Down, "\x1b[B"), (KeyCode::Char('2'), "\x1b[B\r"), (KeyCode::Enter, ""), (KeyCode::BackTab, "\x1b[Z"), (KeyCode::Esc, "\x1b")] {
        key(&mut a, code, KeyModifiers::NONE);
        assert_eq!(String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap(), expected);
    }

    term_of(&mut a, id).feed(b"\x1b[2J\x1b[HImplementing the plan\r\nesc to interrupt");
    term_of(&mut a, id).set_screen_status(Some(Activity::Working));
    assert!(a.focus_choice(id).is_none(), "the approval disappears when work resumes");
}

#[test]
fn focus_prompt_takes_answer_keys_before_saved_drafts_and_composer_lists() {
    use crate::focus::{Menu, MenuKind};
    use crate::panes::term::Term;
    let screen = include_str!("../../tests/fixtures/codex-folder-trust.txt").replace('\n', "\r\n");
    for draft in ["", "Keep this draft", "/mo", "@review"] {
        for picker in ["none", "model", "quips"] {
            let mut a = app(true);
            a.focus.on = true;
            let mut meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
            meta.harness = Some(bro_core::Harness::Codex);
            let mut term = Term::fixed(meta, &screen, a.svc.clone());
            term.set_screen_status(Some(Activity::Blocked));
            let id = a.new_tab(Box::new(term));
            let d = a.focus.draft(id);
            d.area.set_text(draft);
            if picker == "model" { d.menu = Some(Menu { kind: MenuKind::Model, sel: 0, query: String::new() }); }
            d.quips.open = picker == "quips";
            assert!(a.focus_view(id));
            for code in [KeyCode::Down, KeyCode::Up, KeyCode::Enter, KeyCode::Enter] {
                key(&mut a, code, KeyModifiers::NONE);
            }
            assert_eq!(std::mem::take(&mut term_of(&mut a, id).sent), b"\x1b[B\x1b[A\r", "draft {draft:?}, picker {picker}: answer exactly once");
            assert_eq!(a.focus.drafts[&id].area.text(), draft);
            assert_eq!(a.focus.drafts[&id].menu.is_some(), picker == "model");
            assert_eq!(a.focus.drafts[&id].quips.open, picker == "quips");
        }
    }
}

#[test]
fn focus_prompt_enter_keeps_the_native_selection_when_the_screen_changes() {
    use crate::panes::term::Term;
    let mut a = app(true);
    a.focus.on = true;
    let meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
    let mut term = Term::fixed(meta, "Trust this folder?\r\n› 1. Trust and continue\r\n  2. Back", a.svc.clone());
    term.set_screen_status(Some(Activity::Blocked));
    let id = a.new_tab(Box::new(term));
    let shown = a.focus_choice(id).unwrap();
    term_of(&mut a, id).feed("\x1b[2J\x1b[HTrust this folder?\r\n  1. Trust and continue\r\n› 2. Back".as_bytes());
    assert!(term_of(&mut a, id).confirm_prompt(&shown));
    assert_eq!(std::mem::take(&mut term_of(&mut a, id).sent), b"\r", "Enter must not move back to the previously drawn option");
    assert!(!term_of(&mut a, id).confirm_prompt(&shown));
    term_of(&mut a, id).feed("\x1b[2J\x1b[HA different question?\r\n› 1. Yes\r\n  2. No".as_bytes());
    assert!(!term_of(&mut a, id).confirm_prompt(&shown), "an old card cannot confirm a new question");
    assert!(term_of(&mut a, id).sent.is_empty());
}

#[test]
fn focus_prompt_numbers_select_and_commit_once_without_typing_into_the_draft() {
    use crate::panes::term::Term;
    let screen = include_str!("../../tests/fixtures/codex-folder-trust.txt").replace('\n', "\r\n");
    for (digit, expected) in [('1', b"\r".as_slice()), ('2', b"\x1b[B\r".as_slice())] {
        let mut a = app(true);
        a.focus.on = true;
        let mut meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
        meta.harness = Some(bro_core::Harness::Codex);
        let mut term = Term::fixed(meta, &screen, a.svc.clone());
        term.set_screen_status(Some(Activity::Blocked));
        let id = a.new_tab(Box::new(term));
        a.focus.draft(id).area.set_text("Keep this draft");
        key(&mut a, KeyCode::Char('9'), KeyModifiers::NONE);
        assert!(term_of(&mut a, id).sent.is_empty(), "unlisted numbers do not answer");
        key(&mut a, KeyCode::Char(digit), KeyModifiers::NONE);
        key(&mut a, KeyCode::Char(digit), KeyModifiers::NONE);
        key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(std::mem::take(&mut term_of(&mut a, id).sent), expected);
        assert_eq!(a.focus.drafts[&id].area.text(), "Keep this draft");
        term_of(&mut a, id).feed(b"\x1b[2J\x1b[HWorking again\r\nesc to interrupt");
        term_of(&mut a, id).set_screen_status(Some(Activity::Working));
        key(&mut a, KeyCode::Char('2'), KeyModifiers::NONE);
        assert_eq!(a.focus.drafts[&id].area.text(), "Keep this draft2", "the reply box gets its keys back after the prompt");
        assert!(term_of(&mut a, id).sent.is_empty());
    }
}

#[test]
fn focus_mode_keeps_native_forms_visible_and_preserves_the_draft() {
    use crate::panes::term::Term;
    for screen in [
        "Which features?\r\n❯ [ ] Logging\r\n  [x] Metrics\r\nSpace to toggle · Enter to confirm · Esc to cancel",
        "MCP server \"demo\" requests your input\r\nName:\r\n❯ Accept\r\n  Decline\r\nEsc to cancel",
        "Question 1/2\r\nWhere should files go?\r\n› Type your answer\r\nenter to submit answer | esc to interrupt",
        "Question 1/2\r\nChoose one\r\n› 1. One\r\n  2. Two\r\ntab to add notes | enter to submit answer | esc to interrupt",
        "1 of 2\r\nChoose one\r\n› 1. One\r\n  2. Other\r\nenter submit · esc skip · tab main prompt",
        "? 2 questions\r\nalt+up to answer",
        "An agent's new form that Bro has not seen before",
    ] {
        let mut a = app(true);
        a.focus.on = true;
        let meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
        let mut term = Term::fixed(meta, screen, a.svc.clone());
        term.set_screen_status(Some(Activity::Blocked));
        let id = a.new_tab(Box::new(term));
        a.focus.draft(id).area.set_text("Keep this draft");
        assert!(!a.focus_view(id), "the native form must be visible: {screen}");
        key(&mut a, KeyCode::Char('x'), KeyModifiers::NONE);
        assert_eq!(term_of(&mut a, id).sent, b"x", "typing reaches the native form");
        assert_eq!(a.focus.drafts[&id].area.text(), "Keep this draft");
        term_of(&mut a, id).feed(b"\x1b[2J\x1b[HWorking again\r\nesc to interrupt");
        term_of(&mut a, id).set_screen_status(Some(Activity::Working));
        assert!(a.focus_view(id), "the conversation returns after the form closes");
        assert_eq!(a.focus.drafts[&id].area.text(), "Keep this draft");
    }
}

#[test]
fn focus_queued_questions_open_the_native_editor_and_restore_the_draft() {
    use crate::panes::term::Term;
    fn sent(a: &mut App, id: PaneId) -> String {
        String::from_utf8(std::mem::take(&mut term_of(a, id).sent)).unwrap()
    }
    let screen = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../bro-core/tests/fixtures/codex-queued-question.txt")).replace('\n', "\r\n");
    for (screen, shortcut, modifiers, expected) in [
        (screen.clone(), KeyCode::Left, KeyModifiers::SHIFT, "\x1b[1;2D"),
        (screen.replace("shift+← to answer", "alt+up to answer"), KeyCode::Up, KeyModifiers::ALT, "\x1b[1;3A"),
    ] {
        let mut a = app(true);
        a.focus.on = true;
        let mut meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
        meta.harness = Some(bro_core::Harness::Codex);
        let mut term = Term::fixed(meta, &screen, a.svc.clone());
        term.set_screen_status(Some(Activity::Working));
        let id = a.new_tab(Box::new(term));
        a.focus.draft(id).area.set_text("Keep this draft");
        assert_eq!(a.panes[&id].activity(), Some(Activity::Blocked));
        assert!(a.focus_view(id), "the queue must stay visible in Focus");
        assert_eq!(term_of(&mut a, id).focus_queued_questions().unwrap().count, 1);
        assert!(term_of(&mut a, id).sent.is_empty(), "viewing a question never opens or answers it");
        key(&mut a, shortcut, modifiers);
        assert_eq!(sent(&mut a, id), expected, "the displayed shortcut opens the editor exactly once");
        assert!(!a.focus_open_queued_questions(id), "a double click cannot repeat the opening shortcut");
        assert_eq!(sent(&mut a, id), "");
        assert!(!a.focus_view(id), "the native editor takes input while it opens");
        term_of(&mut a, id).feed("\x1b[2J\x1b[HQuestion 1/2\r\nWhere should files go?\r\n› Type your answer\r\nenter to submit answer | esc to interrupt".as_bytes());
        term_of(&mut a, id).set_screen_status(Some(Activity::Blocked));
        key(&mut a, KeyCode::Char('x'), KeyModifiers::NONE);
        key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(sent(&mut a, id), "x\r", "answers go to the native editor");
        assert_eq!(a.focus.drafts[&id].area.text(), "Keep this draft");
        term_of(&mut a, id).feed(b"\x1b[2J\x1b[HQuestion 2/2\r\nChoose one\r\n> 1. One\r\n  2. Other\r\nenter submit | esc skip | tab main prompt");
        assert!(!a.focus_view(id), "all questions keep their native editor");
        term_of(&mut a, id).feed(b"\x1b[2J\x1b[HWorking again\r\nesc to interrupt");
        term_of(&mut a, id).set_screen_status(Some(Activity::Working));
        assert!(a.focus_view(id), "Focus returns when answering is finished");
        assert_eq!(a.focus.drafts[&id].area.text(), "Keep this draft");
        assert!(!a.focus_open_queued_questions(id), "a stale Answer button cannot type into the normal prompt");
        assert_eq!(sent(&mut a, id), "");
    }
}

#[test]
fn focus_prompt_buttons_commit_once_and_reject_stale_cards() {
    use crate::panes::term::Term;
    let mut a = app(true);
    a.focus.on = true;
    let meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
    let mut term = Term::fixed(meta, "First question?\r\n❯ 1. Yes\r\n  2. No", a.svc.clone());
    term.set_screen_status(Some(Activity::Blocked));
    let id = a.new_tab(Box::new(term));
    let first = a.focus_choice(id).unwrap();
    assert!(a.focus_answer(id, &first, "2"));
    assert_eq!(std::mem::take(&mut term_of(&mut a, id).sent), b"\x1b[B\r");
    assert!(!a.focus_answer(id, &first, "2"), "a double click must not submit twice");
    assert!(term_of(&mut a, id).sent.is_empty());

    term_of(&mut a, id).feed("\x1b[2J\x1b[HSecond question?\r\n  1. Yes\r\n❯ 2. No".as_bytes());
    assert!(!a.focus_answer(id, &first, "1"), "the old card cannot answer the next question");
    assert!(term_of(&mut a, id).sent.is_empty());
    let second = a.focus_choice(id).unwrap();
    assert!(a.focus_answer(id, &second, "1"));
    assert_eq!(std::mem::take(&mut term_of(&mut a, id).sent), b"\x1b[A\r");
    term_of(&mut a, id).feed(b"\x1b[2J\x1b[HWorking again\r\nesc to interrupt");
    assert!(!a.focus_answer(id, &second, "1"));
    assert!(a.focus_choice(id).is_none(), "a successfully read empty screen clears the old card");
}

#[test]
fn a_focus_prompt_with_a_long_quip_is_submitted_once_and_awaits_the_transcript() {
    use crate::panes::term::DeliveryState;
    let mut a = app(true);
    a.focus.on = true;
    let id = a.focused().unwrap();
    term_of(&mut a, id).feed(b"\x1b[?2004h");
    term_of(&mut a, id).set_demo_transcript("");
    term_of(&mut a, id).demo_activity = Some(Activity::Idle);
    a.focus.quips.items.push(crate::quips::Quip {
        name: "Long instructions".into(), trigger: "long-test".into(),
        instructions: "Keep the existing behavior and verify the result.\n".repeat(500),
    });
    a.focus.draft(id).area.set_text("Fix the issue :long-test ");
    a.focus_submit(id);
    let sent = &a.focus.drafts[&id].sent[0];
    assert_eq!(sent.delivery.state(), DeliveryState::Sending);
    assert!(sent.text.contains("<bro-quip"));
    assert!(!term_of(&mut a, id).sent.contains(&b'\r'), "Enter must not land inside the paste");
    term_of(&mut a, id).flush_outbox();
    let wire = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert!(wire.starts_with("\x1b[200~Fix the issue "));
    assert!(wire.contains("Keep the existing behavior and verify the result.\n"));
    assert_eq!(wire.matches("\x1b[200~").count(), 1);
    assert_eq!(wire.matches('\r').count(), 1);
    assert!(wire.ends_with("\x1b[201~\r"));
    let text = a.focus.drafts[&id].sent[0].text.clone();
    assert_eq!(a.focus.drafts[&id].sent[0].delivery.state(), DeliveryState::Submitted);
    assert_eq!(a.focus.drafts[&id].sent.len(), 1, "a write receipt is not an acknowledgement from the agent");
    term_of(&mut a, id).set_demo_transcript(&serde_json::json!({"type":"user","message":{"content":text}}).to_string());
    let snapshot = term_of(&mut a, id).insights().unwrap().conversation.unwrap();
    a.focus.draft(id).reconcile(|s| snapshot.items.iter().skip(s.after).any(|it| matches!(it.as_ref(), bro_core::sessions::conversation::Item::You {text, ..} if crate::focus::holds(text, &s.text))));
    assert!(a.focus.drafts[&id].sent.is_empty(), "only the actual transcript replaces the pending message");
}

#[test]
fn quips_complete_expand_with_pictures_and_recall_without_instructions() {
    use crate::focus::{Part, visible};
    let mut a = app(true);
    a.focus.on = true;
    let id = a.focused().unwrap();
    let none = KeyModifiers::NONE;
    let sent = |a: &mut App| {
        term_of(a, id).flush_outbox();
        String::from_utf8(std::mem::take(&mut term_of(a, id).sent)).unwrap()
    };
    a.focus_paste(id, "Explain :plain");
    assert_eq!(a.focus_quip_rows(id).len(), 1);
    key(&mut a, KeyCode::Tab, none);
    assert_eq!(a.focus.drafts[&id].area.text(), "Explain :plain-english ");
    assert_eq!(sent(&mut a), "", "choosing a Quip never sends the message");
    a.focus_attach(id, vec![std::path::PathBuf::from("C:/quip-shot.png")]);
    a.focus_paste(id, " :keep-it-short :plain-english");
    // A completed token is still a completion until a space or Esc closes the picker.
    key(&mut a, KeyCode::Esc, none);
    key(&mut a, KeyCode::Enter, none);
    let wire = sent(&mut a);
    assert!(wire.contains("Use everyday language."));
    assert_eq!(wire.matches("Use everyday language.").count(), 1, "a Quip is expanded once across picture boundaries too");
    assert!(wire.contains("Keep it brief and specific."));
    assert!(wire.contains("quip-shot.png"));
    assert!(!wire.contains("Do not ask questions."), "unused Quips stay local");
    let short = crate::quips::collapse(&a.focus.drafts[&id].sent[0].text);
    assert!(short.contains(":plain-english") && short.contains(":keep-it-short"));
    key(&mut a, KeyCode::Up, none);
    assert_eq!(a.focus.drafts[&id].area.text(), short);
    assert!(!visible(a.focus.drafts[&id].area.text()).contains("<bro-quip"));
    assert!(a.focus.drafts[&id].parts().iter().all(|p| matches!(p, Part::Text(_))));
    a.focus.draft(id).area.set_text("Do it :full-send :full-stop ");
    a.focus_attach(id, vec![std::path::PathBuf::from("C:/keep-me.png")]);
    a.focus_submit(id);
    assert_eq!(sent(&mut a), "");
    assert!(a.focus.drafts[&id].area.text().contains(":full-send"));
    assert_eq!(a.focus.drafts[&id].attachments.len(), 1, "conflicts keep the entire draft");
}

#[test]
fn quips_editor_routes_keys_and_pastes_and_can_save_edit_and_delete() {
    let mut a = app(true);
    let id = a.focused().unwrap();
    let none = KeyModifiers::NONE;
    a.run_act(Act::Quips);
    assert!(!a.focus.on && matches!(a.overlay, Overlay::Quips(owner) if owner == id), "the palette opens the library without changing the session view");
    a.focus_edit_quip(id, None);
    a.focus_paste(id, "My Quip");
    key(&mut a, KeyCode::Tab, none);
    a.focus_paste(id, "my-quip");
    key(&mut a, KeyCode::Tab, none);
    a.focus_paste(id, "Use my own instructions.");
    key(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    let index = a.focus.quips.items.len() - 1;
    assert_eq!(a.focus.quips.items[index].trigger, "my-quip");
    assert!(a.focus.drafts[&id].quips.editor.is_none());
    a.focus_edit_quip(id, Some(index));
    a.focus.draft(id).quips.editor.as_mut().unwrap().fields[2].set_text("Updated instructions.");
    a.focus_save_quip(id);
    a.focus.draft(id).quips.search = "my-quip".into();
    assert_eq!(a.focus_quip_rows(id), [index]);
    a.focus_delete_quip(id);
    assert!(a.focus.drafts[&id].quips.delete_armed);
    assert_eq!(a.focus.quips.items[index].instructions, "Updated instructions.");
    a.focus_delete_quip(id);
    assert!(a.focus_quip_rows(id).is_empty());
    key(&mut a, KeyCode::Esc, none);
    assert!(!a.focus.drafts[&id].quips.open);
    assert!(a.focus.drafts[&id].area.text().is_empty());
}

#[test]
fn quips_picker_ends_with_new_which_saves_straight_into_the_message() {
    let none = KeyModifiers::NONE;
    let mut a = app(true);
    a.focus.on = true;
    let id = a.focused().unwrap();
    a.focus_paste(id, "Wrap up :rem");
    assert_eq!(a.focus_quip_rows(id).len(), 1, "Remotion Update is a starter");
    key(&mut a, KeyCode::Up, none);
    key(&mut a, KeyCode::Enter, none);
    assert!(matches!(a.overlay, Overlay::Quips(owner) if owner == id), "New… opens the editor over the session");
    let e = a.focus.drafts[&id].quips.editor.as_ref().unwrap();
    assert!(e.insert && e.original.is_none());
    assert_eq!(e.fields[1].text(), "rem", "what follows the colon becomes the shortcut");
    key(&mut a, KeyCode::Esc, none);
    assert!(matches!(a.overlay, Overlay::None), "leaving the editor goes back to the message, not the library");
    assert_eq!(a.focus.drafts[&id].area.text(), "Wrap up :rem");
    assert_eq!(a.focus_quip_rows(id).len(), 1, "with the picker as it was");
    key(&mut a, KeyCode::Down, none);
    key(&mut a, KeyCode::Tab, none);
    a.focus_paste(id, "Remind Me");
    key(&mut a, KeyCode::Tab, none);
    a.focus_paste(id, "ind");
    key(&mut a, KeyCode::Tab, none);
    a.focus_paste(id, "Remind me what changed.");
    key(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(matches!(a.overlay, Overlay::None));
    assert_eq!(a.focus.quips.items.last().unwrap().trigger, "remind");
    assert_eq!(a.focus.drafts[&id].area.text(), "Wrap up :remind ", "the new Quip takes the place of the query");
    key(&mut a, KeyCode::Enter, none);
    term_of(&mut a, id).flush_outbox();
    let wire = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert!(wire.contains("Remind me what changed."), "{wire:?}");

    // The terminal view: New… past the matches; saving attaches the Quip as picking one does.
    let mut a = app(true);
    let id = a.focused().unwrap();
    let sent = |a: &mut App| String::from_utf8(std::mem::take(&mut term_of(a, id).sent)).unwrap();
    for c in ":plain".chars() { key(&mut a, KeyCode::Char(c), none); }
    key(&mut a, KeyCode::Down, none);
    key(&mut a, KeyCode::Enter, none);
    assert!(matches!(a.overlay, Overlay::Quips(owner) if owner == id));
    assert_eq!(a.focus.drafts[&id].quips.editor.as_ref().unwrap().fields[1].text(), "plain");
    a.focus_paste(id, "Plainer");
    key(&mut a, KeyCode::Tab, none);
    a.focus_paste(id, "-er");
    key(&mut a, KeyCode::Tab, none);
    a.focus_paste(id, "Even plainer.");
    key(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert!(matches!(a.overlay, Overlay::None));
    assert_eq!(a.focus.drafts[&id].terminal_quips.pending.iter().map(|q| q.trigger.as_str()).collect::<Vec<_>>(), ["plain-er"]);
    assert!(a.focus.drafts[&id].terminal_quips.query.is_none());
    assert_eq!(sent(&mut a), "", "nothing reaches the terminal until you send");
    // With nothing matching, New… is only a click away: Enter still sends what you wrote.
    for c in " :zzz".chars() { key(&mut a, KeyCode::Char(c), none); }
    key(&mut a, KeyCode::Down, none);
    assert!(a.focus.drafts[&id].terminal_quips.query.is_none(), "the arrows do not reach New… past no matches");
    key(&mut a, KeyCode::Enter, none);
    assert!(matches!(a.overlay, Overlay::None));
    term_of(&mut a, id).flush_outbox();
    let wire = sent(&mut a);
    assert!(wire.contains(":zzz") && wire.contains("Even plainer."), "{wire:?}");
}

#[test]
fn quips_can_be_managed_from_settings_without_switching_to_an_agent() {
    let mut a = app(true);
    a.run_act(Act::Settings);
    let settings = a.focused().unwrap();
    assert!(a.panes[&settings].as_term_ref().is_none());
    let count = a.focus.quips.items.len();
    for _ in 0..10 { key(&mut a, KeyCode::Tab, KeyModifiers::NONE); }
    assert!(draw(&mut a).contains("Manage Quips"));
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::Quips(id) if id == settings));
    assert!(!a.focus.on, "managing the library does not switch conversation mode on");
    key(&mut a, KeyCode::Char('n'), KeyModifiers::CONTROL);
    a.paste("My settings Quip");
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    a.paste("settings-quip");
    key(&mut a, KeyCode::Tab, KeyModifiers::NONE);
    a.paste("Use these instructions.");
    key(&mut a, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert_eq!(a.focus.quips.items.len(), count + 1);
    assert_eq!(a.focus.quips.items.last().unwrap().trigger, "settings-quip");
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert!(a.focus.drafts[&settings].quips.editor.is_some(), "Enter edits when there is no agent to insert into");
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(a.overlay, Overlay::None));
    assert_eq!(a.focused(), Some(settings));
    assert!(a.focus.drafts[&settings].area.text().is_empty());
    a.panes.clear();
    a.tabs.clear();
    a.run_act(Act::Quips);
    assert!(matches!(a.overlay, Overlay::Quips(0)), "the library also opens with no sessions at all");
}

#[test]
fn terminal_quips_keep_tags_local_and_append_only_selected_instructions_on_send() {
    let mut a = app(true);
    let id = a.focused().unwrap();
    assert!(!a.focus.on);
    let none = KeyModifiers::NONE;
    let sent = |a: &mut App| String::from_utf8(std::mem::take(&mut term_of(a, id).sent)).unwrap();
    for c in "Explain this :plain".chars() { key(&mut a, KeyCode::Char(c), none); }
    assert_eq!(sent(&mut a), "Explain this ");
    assert_eq!(a.terminal_quip_rows(id).len(), 1);
    key(&mut a, KeyCode::Tab, none);
    assert_eq!(a.focus.drafts[&id].terminal_quips.pending[0].trigger, "plain-english");
    assert_eq!(sent(&mut a), "", "choosing a Quip never sends text to the terminal or submits");
    for c in ":keep-it-short".chars() { key(&mut a, KeyCode::Char(c), none); }
    key(&mut a, KeyCode::Char(' '), none);
    assert_eq!(a.focus.drafts[&id].terminal_quips.pending.len(), 2);
    // Changing the library after selection does not change the instructions already attached.
    let index = a.focus.quips.items.iter().position(|q| q.trigger == "plain-english").unwrap();
    a.focus.quips.items[index].instructions = "Edited later.".into();
    key(&mut a, KeyCode::Enter, none);
    let wire = sent(&mut a);
    assert!(wire.contains("Use everyday language.") && wire.contains("Keep it brief and specific."), "{wire:?}");
    assert!(!wire.contains("Edited later.") && !wire.contains("Do not ask questions."));
    assert!(!wire.contains('\u{15}'), "the native editor is never cleared or reconstructed");
    assert!(a.focus.drafts[&id].terminal_quips.pending.is_empty());
    assert!(!a.focus.on, "Quips keep the terminal view");
}

#[test]
fn terminal_quips_preserve_literal_colons_commands_and_shell_keys() {
    let mut a = app(true);
    let id = a.focused().unwrap();
    let none = KeyModifiers::NONE;
    for c in "Visit https://example.com at 12:30 :unknown".chars() { key(&mut a, KeyCode::Char(c), none); }
    key(&mut a, KeyCode::Esc, none);
    let wire = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert_eq!(wire, "Visit https://example.com at 12:30 :unknown");
    assert!(a.focus.drafts[&id].terminal_quips.pending.is_empty());
    for c in " `example :full-send ` ".chars() { key(&mut a, KeyCode::Char(c), none); }
    assert!(a.focus.drafts[&id].terminal_quips.query.is_none(), "typed code stays literal too");
    key(&mut a, KeyCode::Char('c'), KeyModifiers::CONTROL);
    term_of(&mut a, id).sent.clear();
    a.paste("/model ");
    for c in ":plain-english".chars() { key(&mut a, KeyCode::Char(c), none); }
    let wire = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert_eq!(wire, "/model :plain-english");
    assert!(a.focus.drafts[&id].terminal_quips.query.is_none());
    let shell = a.panes.iter().find(|(_, p)| p.as_term_ref().is_some_and(|t| t.meta.harness.is_none())).map(|(id, _)| *id).unwrap();
    a.focus_pane(shell);
    for c in ":plain-english".chars() { key(&mut a, KeyCode::Char(c), none); }
    assert_eq!(String::from_utf8(std::mem::take(&mut term_of(&mut a, shell).sent)).unwrap(), ":plain-english");
}

#[test]
fn terminal_quips_support_pastes_removal_conflicts_and_permission_prompts() {
    let mut a = app(true);
    let id = a.focused().unwrap();
    a.paste("Explain :plain-english :keep-it-short");
    assert_eq!(a.focus.drafts[&id].terminal_quips.pending.len(), 2);
    let text = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert_eq!(text, "Explain  ");
    a.terminal_remove_quip(id, 1);
    assert_eq!(a.focus.drafts[&id].terminal_quips.pending.len(), 1);
    term_of(&mut a, id).demo_activity = Some(Activity::Blocked);
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap(), "\r", "a permission answer receives no instructions");
    assert_eq!(a.focus.drafts[&id].terminal_quips.pending.len(), 1);
    term_of(&mut a, id).demo_activity = Some(Activity::Idle);
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    term_of(&mut a, id).sent.clear();
    assert!(a.focus.drafts[&id].terminal_quips.pending.is_empty());
    a.paste(":full-send :full-stop");
    assert!(term_of(&mut a, id).sent.is_empty(), "a conflicting paste is not partly sent");
    assert!(a.focus.drafts[&id].terminal_quips.pending.is_empty());
    a.paste("Keep `:full-send` and C:/files/file.txt literal");
    assert!(a.focus.drafts[&id].terminal_quips.pending.is_empty());
    assert!(String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap().contains("`:full-send`"));
    a.paste(" `");
    a.paste(":full-send");
    assert!(a.focus.drafts[&id].terminal_quips.pending.is_empty(), "a pasted code span can continue across multiple pastes");
    a.paste("` :plain-english");
    assert_eq!(a.focus.drafts[&id].terminal_quips.pending.iter().map(|q| q.trigger.as_str()).collect::<Vec<_>>(), ["plain-english"], "shortcuts work again after the code span closes");
}

#[test]
fn terminal_quips_use_bracketed_paste_for_codex_and_keep_multiline_input_intact() {
    use crate::panes::term::Term;
    let mut a = app(true);
    let mut meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
    meta.harness = Some(bro_core::Harness::Codex);
    let id = a.new_tab(Box::new(Term::fixed(meta, "\x1b[?2004h› ", a.svc.clone())));
    a.paste("Keep this\nmultiline draft ");
    a.paste(":second-look");
    assert_eq!(a.focus.drafts[&id].terminal_quips.pending.len(), 1);
    let native = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert!(native.contains("Keep this\rmultiline draft ") && native.contains("\x1b[200~"));
    key(&mut a, KeyCode::Enter, KeyModifiers::NONE);
    let wire = String::from_utf8(std::mem::take(&mut term_of(&mut a, id).sent)).unwrap();
    assert!(wire.contains("\x1b[200~\n\n<bro-quip") && wire.contains("Review your answer or work before finishing."), "{wire:?}");
    assert!(wire.ends_with("\x1b[201~"), "the existing delayed Enter follows the entire paste");
    assert!(!wire.contains("Keep this"), "the native draft is never sent a second time");
}

#[test]
fn new_task_starts_in_the_project_new_session_would_open_in() {
    let mut a = app(true);
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (dir.path().join("first"), dir.path().join("second"));
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    a.open_projects.roots.clear();
    a.open_projects.add(first.clone());
    a.open_projects.add(second.clone());
    a.pick_project(first.clone());
    a.open(Box::new(crate::views::coordination::CoordinationView::new()), Place::Tab);
    let form_project = |a: &App| a.panes.values().find_map(|p| p.as_any().downcast_ref::<crate::views::coordination::CoordinationView>()).and_then(|v| v.form_project());
    // no tick between the project switch and the key: New still reads the latest interaction
    key(&mut a, KeyCode::Char('n'), KeyModifiers::NONE);
    assert_eq!(form_project(&a), Some(first.display().to_string()));
    key(&mut a, KeyCode::Esc, KeyModifiers::NONE);
    a.pick_project(second.clone());
    key(&mut a, KeyCode::Char('n'), KeyModifiers::NONE);
    assert_eq!(form_project(&a), Some(second.display().to_string()), "reopening New follows the project just picked");
    assert_eq!(a.preferred_dir(), Some(second.clone()), "the same value New Session opens with");
    // an open form keeps its project while it is edited, even if the current project moves
    a.pick_project(first);
    key(&mut a, KeyCode::Char('x'), KeyModifiers::NONE);
    assert_eq!(form_project(&a), Some(second.display().to_string()));
}

/// A demo pane is drawn again at every size its tile takes, so it never reads as a screen cut by a resize.
#[test]
fn scene_pane_redraws_at_each_width() {
    use crate::panes::term::Term;
    let a = app(true);
    let mut meta = a.panes[&a.focused().unwrap()].as_term_ref().unwrap().meta.clone();
    meta.sid = "scene".into();
    let mut t = Term::scene(meta, |cols, rows| crate::services::demo::scene(Some(bro_core::Harness::Claude), false, cols, rows), a.svc.clone());
    assert!(!t.started());
    for cols in [90u16, 34, 120] {
        t.resize(30, cols);
        assert!(t.started());
        let rows = t.screen_rows();
        let box_rows: Vec<&String> = rows.iter().filter(|r| r.starts_with(['╭', '│', '╰'])).collect();
        assert_eq!(box_rows.len(), 4, "{cols} cols: the welcome box stays whole\n{}", rows.join("\n"));
        assert!(rows.iter().any(|r| r.contains("Pondering")), "{cols} cols");
        assert!(!rows.iter().any(|r| r.contains("PS ")), "{cols} cols: no prompt of a shell's own");
        let cols_of = |r: &&String| unicode_width::UnicodeWidthStr::width(r.trim_end());
        assert!(rows.iter().all(|r| unicode_width::UnicodeWidthStr::width(r.trim_end()) <= cols as usize));
        assert!(box_rows.iter().all(|r| cols_of(r) == cols_of(&box_rows[0])));
    }
}

#[test]
fn slop_collector_cleanups_pop_up_once_and_only_while_fresh() {
    use bro_core::slop::{Cleanup, Ledger, Reason, Report};
    let mut a = app(false);
    let now = crate::util::now_ms() as u64;
    let cleanup = |seq, at_ms| Cleanup {
        seq,
        at_ms,
        title: "Chrome from Remotion".into(),
        what: "Remotion's headless Chrome".into(),
        project: Some("film".into()),
        session_label: "Night Before".into(),
        processes: 21,
        memory: 7 << 30,
        reason: Reason::Unattended,
        waited_secs: 600,
        ..Cleanup::default()
    };
    let report = |recent: Vec<Cleanup>| Report { on: true, supported: true, ledger: Ledger { seq: recent.first().map_or(0, |c| c.seq), recent, ..Ledger::default() }, ..Report::default() };
    // the first report a window hears says what came before: no replay
    a.host_event(crate::services::host::HostEvent::Slop(Box::new(report(vec![cleanup(4, now - 1_000)]))));
    assert!(a.toasts.items.is_empty());
    assert_eq!(a.svc.state().host.slop.as_ref().map(|r| r.ledger.seq), Some(4));
    // a new cleanup pops up
    a.host_event(crate::services::host::HostEvent::Slop(Box::new(report(vec![cleanup(5, now), cleanup(4, now - 1_000)]))));
    let text = a.toasts.latest().map(|t| t.text.clone()).unwrap_or_default();
    assert_eq!(text, "Slop Collector closed Chrome from Remotion in film, unused for 10 min · 7.0 GB of memory back");
    // the same report again says nothing new; an old cleanup a reconnect brings in isn't news
    let n = a.toasts.items.len();
    a.host_event(crate::services::host::HostEvent::Slop(Box::new(report(vec![cleanup(5, now), cleanup(4, now - 1_000)]))));
    a.host_event(crate::services::host::HostEvent::Slop(Box::new(report(vec![cleanup(6, now - 3_600_000), cleanup(5, now)]))));
    assert_eq!(a.toasts.items.len(), n);
    // two at once: one note for both
    a.host_event(crate::services::host::HostEvent::Slop(Box::new(report(vec![cleanup(8, now), cleanup(7, now), cleanup(6, now - 3_600_000)]))));
    assert!(a.toasts.latest().unwrap().text.starts_with("Slop Collector cleaned up 2 leftovers · 14.0 GB of memory back"), "{:?}", a.toasts.latest());
}
