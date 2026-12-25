//! The open overlay. Each one is drawn natively by its own module when that module does (see
//! [`super::surface`]); otherwise the terminal UI's drawing of it is painted cell for cell and clicks are
//! translated to its cells, so every overlay works either way.

pub(super) mod computers;
mod confirm;
mod help;
mod palette;
mod resume;

use super::Gui;
use super::kit::Ui;
use super::surface::Cx;
use super::tui::{Grid, TuiCanvas};
use crate::app::{App, Overlay};
use bro_gfx::{Point, Rect};
use crossterm::event::{KeyModifiers, MouseButton as CButton};

/// How the open overlay was drawn this frame.
#[derive(Clone, Copy, Debug)]
pub enum Drawn {
    Native,
    Fallback(Grid),
}

pub fn draw(app: &mut App, ui: &mut Ui, canvas: &mut TuiCanvas, window: Rect, body: Rect, focused: bool, icons: &mut super::icons::Icons) -> Option<Drawn> {
    // (the list of every session closes itself when the last one does)
    app.refresh_session_list();
    if !app.overlay.is_open() {
        // just closed: what was on screen fades out where it was (it takes no clicks)
        ui.ghost_leave("overlay", Point::new(0.0, 6.0), 1.0, window.center());
        return None;
    }
    let time = app.start.elapsed().as_secs_f64();
    app.refresh_team_view();
    app.launcher_asks();
    let prev = ui.layer();
    let start = ui.group_start();
    // Leave the list in place while asking whether to stop a busy session.
    if let Some(list) = app.overlay.visible_session_list() {
        let marks: Vec<_> = list.entries.iter().map(|e| {
            let project = app.panes.get(&e.pane).and_then(|p| p.as_term_ref())
                .filter(|_| e.project_key != crate::panes::term::ORCHESTRATOR_KEY)
                .map_or(super::Look::Letter, |t| icons.look(&e.project_key, &t.meta.project.root));
            (e.pane, super::chrome::session_mark(app, e.pane, ui.t), project)
        }).collect();
        let active = focused && app.session_list_open();
        if let Some(v) = app.overlay.visible_session_list_mut() {
            crate::session_list::gui::draw(v, ui, body, &marks, active);
        }
        if matches!(app.overlay, Overlay::Confirm(_)) {
            // Text and pictures are batched separately from fills within a layer.
            ui.layer();
        }
    }
    let native = match &app.overlay {
        Overlay::Palette(_) => palette::draw(app, ui, window, time),
        Overlay::Help(_) => help::draw(app, ui, window, time),
        Overlay::Resume(_) => resume::draw(app, ui, window, time),
        Overlay::Computers(_) => computers::draw(app, ui, window, time),
        Overlay::Confirm(_) => confirm::draw(app, ui, window, time),
        Overlay::Quips(id) => { let id = *id; super::focus::draw_quips_overlay(app, ui, id, window); true }
        Overlay::Sessions(_) => true,
        _ => {
            let alt = app.alt_down.is_some_and(|t| t.elapsed() >= crate::app::alt_hints::HOLD);
            let cx = Cx { svc: &app.svc, keymap: &app.keymap, time, focused, alt };
            match &mut app.overlay {
                Overlay::Launcher(l) => {
                    // Create Slop is a studio: its page takes the window's width, over the sidebar (the row of
                    // tabs and the window's buttons stay above it)
                    let m = crate::app::gui::layout::MARGIN;
                    let area = if l.fills_window() { Rect::new(window.x + m, body.y, (body.right() - window.x - m).max(0.0), body.h) } else { body };
                    crate::launcher::gui::draw(l, ui, area, &cx)
                }
                Overlay::File(v) => crate::file_view::gui::draw(v, ui, window, &cx),
                Overlay::AgentFiles(v) => crate::agent_files::gui::draw(v, ui, window, &cx),
                Overlay::Team(v) => crate::team_board::gui::draw(v, ui, window, &cx),
                Overlay::Watchdog(v) => {
                    let dog = app.svc.watchdog(&v.sid);
                    crate::watchdog::view::gui::draw(v, ui, window, dog.as_ref(), &cx)
                }
                Overlay::WatchdogPrompt(e) => crate::watchdog::prompt_editor::gui::draw(e, ui, window, &cx),
                _ => false,
            }
        }
    };
    if native {
        ui.ghost_keep("overlay", start);
    } else {
        ui.ghost_drop("overlay");
    }
    ui.set_layer(prev);
    if native {
        return Some(Drawn::Native);
    }
    super::tui::draw_overlay(app, ui, canvas, window, body).map(Drawn::Fallback)
}

/// Target `n` of the natively drawn overlay was clicked.
pub fn click(g: &mut Gui, n: usize, p: Point, button: CButton, m: KeyModifiers, count: u32) {
    if button == CButton::Middle && let Overlay::Sessions(v) = &g.app.overlay {
        let o = crate::session_list::gui::middle(v, n, count);
        g.app.session_list_outcome(o);
        return;
    }
    if button != CButton::Left {
        return;
    }
    if let Overlay::Quips(id) = g.app.overlay {
        super::focus::click(g, id, n, p, count);
        return;
    }
    let app = &mut g.app;
    match &app.overlay {
        Overlay::Palette(_) => return palette::click(app, n, p, m, count),
        Overlay::Help(_) => return help::click(app, n, p, m, count),
        Overlay::Resume(_) => return resume::click(app, n, p, m, count),
        Overlay::Computers(_) => return computers::click(app, n),
        Overlay::Confirm(_) => return confirm::click(app, n, p, m, count),
        _ => {}
    }
    match &mut app.overlay {
        Overlay::Launcher(l) => {
            let o = crate::launcher::gui::click(l, n, p, m, count);
            apply_launcher(app, o);
        }
        Overlay::File(v) => {
            let o = crate::file_view::gui::click(v, n, p, m, count);
            app.file_view_outcome(o);
        }
        Overlay::AgentFiles(v) => {
            let o = crate::agent_files::gui::click(v, n, p, m, count);
            app.agent_files_outcome(o);
        }
        Overlay::Team(v) => {
            let o = crate::team_board::gui::click(v, n, p, m, count);
            app.team_outcome(o);
        }
        Overlay::Sessions(v) => {
            let o = crate::session_list::gui::click(v, n, p, m, count);
            app.session_list_outcome(o);
        }
        Overlay::Watchdog(v) => {
            let dog = app.svc.watchdog(&v.sid);
            let o = crate::watchdog::view::gui::click(v, n, p, m, count, dog.as_ref());
            app.watchdog_outcome(o);
        }
        Overlay::WatchdogPrompt(e) => {
            let o = crate::watchdog::prompt_editor::gui::click(e, n, p, m, count);
            app.watchdog_prompt_outcome(o);
        }
        _ => {}
    }
}

/// The wheel over the natively drawn overlay (`n`: the target under the pointer, if any).
pub fn wheel(g: &mut Gui, n: Option<usize>, down: bool) {
    if let Overlay::Quips(id) = g.app.overlay {
        super::focus::wheel(g, id, super::scroll::Wheel::Lines(if down { -1.0 } else { 1.0 }));
        return;
    }
    let shift = g.mods.shift_key();
    let app = &mut g.app;
    match &mut app.overlay {
        // shift+wheel moves a file sideways 8 columns a notch, as the terminal UI's horizontal wheel does
        Overlay::File(v) if shift => v.left = if down { v.left + 8 } else { v.left.saturating_sub(8) },
        Overlay::Palette(_) => palette::wheel(app, n, down),
        Overlay::Help(_) => help::wheel(app, n, down),
        Overlay::Resume(_) => resume::wheel(app, n, down),
        Overlay::Computers(_) => computers::wheel(app, down),
        Overlay::Launcher(l) => crate::launcher::gui::wheel(l, n, down),
        Overlay::File(v) => crate::file_view::gui::wheel(v, n, down),
        Overlay::AgentFiles(v) => crate::agent_files::gui::wheel(v, n, down),
        Overlay::Team(v) => crate::team_board::gui::wheel(v, n, down),
        Overlay::Sessions(v) => crate::session_list::gui::wheel(v, n, down),
        Overlay::Watchdog(v) => crate::watchdog::view::gui::wheel(v, n, down),
        Overlay::WatchdogPrompt(e) => crate::watchdog::prompt_editor::gui::wheel(e, n, down),
        _ => {}
    }
}

/// What the launcher asked for (the same handling as a key or a terminal-UI click).
pub fn apply_launcher(app: &mut App, o: crate::launcher::Outcome) {
    use crate::launcher::Outcome;
    match o {
        Outcome::None => app.remember_launcher_permission(),
        Outcome::Close => app.overlay = Overlay::None,
        Outcome::Profiles => {
            app.overlay = Overlay::None;
            app.open_view("profiles");
        }
        Outcome::Project(dir) => app.select_launcher_project(dir),
        Outcome::CreateProject(dir, request) => app.create_project_folder(dir, request),
        Outcome::Launch(spec, place) => {
            app.overlay = Overlay::None;
            app.launch_spec(spec, place);
        }
        Outcome::Resume(idx) => {
            app.overlay = Overlay::None;
            app.open_resume(idx);
        }
        Outcome::ResumeMany(idx) => {
            app.overlay = Overlay::None;
            app.resume_many(&idx);
        }
        Outcome::Archive(id, on) => app.continue_archive(id, on),
        Outcome::UndoArchive => app.undo_archive(),
        Outcome::Install(h) => {
            app.overlay = Overlay::None;
            app.install_agent(h);
        }
        Outcome::SignIn => {
            app.overlay = Overlay::None;
            app.sign_in_gemini();
        }
        Outcome::InstallTool(tool, again) => {
            app.overlay = Overlay::None;
            app.install_tool(tool, again);
        }
        Outcome::SaveKey(tool, key) => app.svc.save_studio_key(tool, key),
    }
}
