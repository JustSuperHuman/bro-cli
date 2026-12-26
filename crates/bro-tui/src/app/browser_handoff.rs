//! Browser completion resumes only its owning idle agent, through the same
//! confirmed paste/Enter delivery path as a normal conversation message.
use super::App;
use crate::pane::Activity;
use crate::panes::term::{Delivery, DeliveryState};
use bro_bridge::BrowserHandoff;
use ratatui::layout::Rect;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HandoffAction {
    Open(u32, String),
    Return(u32, String),
    Dismiss(u32, String),
    Next,
}

pub(super) fn copy(handoff: &BrowserHandoff) -> (&'static str, String) {
    let page = if handoff.title.trim().is_empty() { "Browser tab" } else { handoff.title.trim() };
    match handoff.phase.as_str() {
        "requested" if handoff.returning => ("Handing the browser back", format!("{page} · The agent picks up from here.")),
        "requested" => ("Browser needs your input", if handoff.reason.trim().is_empty() { page.to_owned() } else { format!("{page} · {}", handoff.reason.trim()) }),
        _ => ("You have the browser", format!("{page} · Select Return control in the viewer when you’re finished.")),
    }
}

pub(super) fn buttons(h: &BrowserHandoff) -> [(&'static str, HandoffAction); 2] {
    [
        (if h.viewer_available { "Open browser" } else { "View request" }, HandoffAction::Open(h.tab_id, h.id.clone())),
        (if h.returning { "Returning…" } else { "Return control" }, HandoffAction::Return(h.tab_id, h.id.clone())),
    ]
}

#[derive(Default)]
pub(super) struct State {
    pub(super) selected: usize,
    pub(super) visible: Vec<BrowserHandoff>,
    // Dismissal belongs to this window, never to a tab or session as a whole.
    hidden: Vec<(u32, String)>,
    pub(super) hits: Vec<(Rect, HandoffAction)>,
    sent: HashMap<String, (String, Delivery, Instant)>,
}

impl App {
    pub(super) fn sync_browser_handoffs(&mut self) {
        self.set_browser_handoffs(self.svc.browser_handoffs());
    }

    pub(super) fn set_browser_handoffs(&mut self, mut pending: Vec<BrowserHandoff>) {
        let state = &mut self.browser_handoffs;
        state.hidden.retain(|(tab, id)| pending.iter().any(|h| h.tab_id == *tab && h.id == *id));
        pending.retain(|h| !state.hidden.iter().any(|(tab, id)| h.tab_id == *tab && h.id == *id));
        if pending.is_empty() && state.visible.is_empty() { return; }
        state.visible = pending;
        self.assign_browser_handoffs();
    }

    pub(super) fn browser_action(&mut self, action: HandoffAction) {
        let state = &mut self.browser_handoffs;
        match action {
            HandoffAction::Next => state.selected = state.selected.wrapping_add(1),
            HandoffAction::Dismiss(tab, id) => {
                let Some(index) = state.visible.iter().position(|h| h.tab_id == tab && h.id == id) else { return };
                state.visible.remove(index);
                state.hidden.push((tab, id));
                self.assign_browser_handoffs();
            }
            HandoffAction::Open(tab, ref id) | HandoffAction::Return(tab, ref id) => {
                if !state.visible.iter().any(|h| h.tab_id == tab && h.id == *id && h.phase == "requested" && !h.returning) {
                    return;
                }
                if matches!(action, HandoffAction::Open(..)) {
                    self.svc.open_browser_handoff(tab, id);
                } else {
                    self.svc.return_browser_handoff(tab, id.clone());
                }
            }
        }
    }

    fn assign_browser_handoffs(&mut self) {
        let pending = &self.browser_handoffs.visible;
        for pane in self.panes.values_mut() {
            let Some(term) = pane.as_term() else { continue };
            let next = pending.iter().find(|h| h.session.as_deref() == Some(term.meta.sid.as_str()));
            if term.browser_handoff.as_ref() != next {
                term.browser_handoff = next.cloned();
            }
        }
    }

    /// Reserve the banner above the terminal so clicks and selection stay in pane coordinates.
    pub(super) fn draw_browser_handoff(&mut self, f: &mut ratatui::Frame) {
        use crate::ui::{self, fg};
        use ratatui::{style::{Modifier, Style}, text::Span};

        let state = &mut self.browser_handoffs;
        state.hits.clear();
        let count = state.visible.len();
        if count == 0 || self.body.width < 24 || self.body.height < 9 { return; }
        let index = state.selected % count;
        let h = &state.visible[index];
        let t = &self.theme;
        let ready = h.phase == "requested" && !h.returning;
        let tone = if ready { t.warning() } else { t.good };
        let area = Rect { height: 3, ..self.body };
        self.body.y += area.height;
        self.body.height -= area.height;
        if t.painted() {
            f.buffer_mut().set_style(area, Style::default().bg(crate::theme::mix(t.bg, tone, 0.08)));
        }
        let row = Rect { height: 1, ..area };
        let (title, message) = copy(h);
        let close = Rect { x: area.right() - 3, width: 3, ..row };
        let hot = |r: Rect, style: Style| if r.contains(self.hover) { style.add_modifier(Modifier::REVERSED) } else { style };
        let mut right = vec![];
        if count > 1 {
            let label = if area.width >= 46 { format!(" {}/{} · Next ", index + 1, count) } else { " Next ".into() };
            let width = ui::width(&label) as u16;
            let next = Rect { x: close.x - width, width, ..row };
            right.push(Span::styled(label, hot(next, fg(t.accent))));
            state.hits.push((next, HandoffAction::Next));
        }
        right.push(Span::styled(" × ", hot(close, fg(t.fg))));
        state.hits.push((close, HandoffAction::Dismiss(h.tab_id, h.id.clone())));
        ui::line_lr(f, row, vec![Span::styled(" ● ", fg(tone)), Span::styled(title, fg(t.fg).add_modifier(Modifier::BOLD))], right);
        let message = message.replace(char::is_control, " ");
        ui::line(f, Rect { y: row.y + 1, ..row }, vec![Span::raw("   "), Span::styled(ui::fit(&message, area.width as usize - 4), ui::muted(t))]);
        let mut x = row.x + 3;
        for (i, (label, action)) in buttons(h).into_iter().enumerate() {
            let label = if row.width >= 35 { label } else if i == 0 { "Open" } else if h.returning { "Returning…" } else { "Return" };
            let width = ui::width(label) as u16 + 2;
            let button = Rect { x, y: row.y + 2, width, height: 1 };
            let style = if ready {
                state.hits.push((button, action));
                hot(button, if i == 0 { ui::band_style(t.accent, true, t) } else { fg(t.fg) })
            } else { ui::muted(t) };
            ui::line(f, button, vec![Span::styled(format!(" {label} "), style)]);
            x += width + 1;
        }
    }

    pub(super) fn browser_resume(
        &mut self,
        id: String,
        event: String,
        text: String,
        reply: tokio::sync::oneshot::Sender<Result<bool, String>>,
    ) {
        if reply.is_closed() {
            return;
        }
        if self
            .browser_handoffs
            .sent
            .get(&event)
            .is_some_and(|(_, delivery, _)| matches!(delivery.state(), DeliveryState::Failed(_)))
        {
            self.browser_handoffs.sent.remove(&event);
        }
        let delivery = if let Some((session, delivery, _)) = self.browser_handoffs.sent.get(&event)
        {
            if *session != id {
                let _ = reply.send(Err("Browser handoff identity changed.".into()));
                return;
            }
            delivery.clone()
        } else {
            let Some(pane) = self.term_id(&id) else {
                let _ = reply.send(Err("The browser's owning session is not open.".into()));
                return;
            };
            if self.focus.drafts.get(&pane).is_some_and(|draft| {
                !draft.area.text().trim().is_empty() || !draft.attachments.is_empty()
            }) {
                let _ = reply.send(Ok(false));
                return;
            }
            let Some(term) = self.panes.get_mut(&pane).and_then(|pane| pane.as_term()) else {
                let _ = reply.send(Ok(false));
                return;
            };
            if term.meta.harness.is_none()
                || crate::pane::Pane::activity(term) != Some(Activity::Idle)
                || term.focus_choice().is_some()
                || !term.background_editor_empty()
            {
                let _ = reply.send(Ok(false));
                return;
            }
            let delivery = term.send_message(&text);
            self.browser_handoffs
                .sent
                .retain(|_, (_, _, at)| at.elapsed() < Duration::from_secs(86_400));
            self.browser_handoffs
                .sent
                .insert(event, (id, delivery.clone(), Instant::now()));
            delivery
        };
        let _ = std::thread::Builder::new()
            .name("bro-browser-resume".into())
            .spawn(move || {
                let until = Instant::now() + Duration::from_secs(30);
                while !reply.is_closed() {
                    match delivery.state() {
                        DeliveryState::Submitted => {
                            let _ = reply.send(Ok(true));
                            return;
                        }
                        DeliveryState::Failed(error) => {
                            let _ = reply.send(Err(error));
                            return;
                        }
                        DeliveryState::Sending if Instant::now() < until => {
                            std::thread::sleep(Duration::from_millis(50))
                        }
                        _ => {
                            let _ = reply.send(Err(
                                "The browser wake-up has not confirmed submission yet.".into(),
                            ));
                            return;
                        }
                    }
                }
            });
    }
}
