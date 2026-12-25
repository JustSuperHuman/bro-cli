//! The computer switcher (alt+shift+C): this computer and every other one on the accounts signed in to here, one
//! key or click away. State, keys and the terminal UI's drawing; `app/gui/overlays/computers.rs` draws it in the
//! desktop app.
//! The list itself is read by `services/visit.rs` and only shown here.

use crate::services::visit::{AccountPlaces, Place, VisitState};
use crate::theme::Theme;
use crate::ui::{self, fg, muted};
use bro_core::jsh::accounts::Adding;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{Frame, layout::Rect, text::Span};

/// A line of the switcher.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// The computer this Bro runs on, always first.
    Here { name: String, system: String },
    /// An account's name over its computers.
    Account { id: String, name: String, main: bool },
    Computer(Place),
    /// Something to read under an account: why its list is missing, or that it has no other computer.
    Note(String),
    /// Sign in to another account.
    Add,
    /// Waiting for that sign-in to be approved in the browser: the code to match.
    Approve { code: String },
}

impl Row {
    /// It can be chosen.
    pub fn picks(&self) -> bool {
        match self {
            Row::Here { .. } | Row::Add | Row::Approve { .. } => true,
            Row::Computer(p) => p.blocked.is_none(),
            Row::Account { .. } | Row::Note(_) => false,
        }
    }
}

pub enum Outcome {
    None,
    Close,
    Here,
    Go(Place),
    Add,
    /// Open the waiting approval's page again.
    Approve,
    /// Give up on it.
    StopAdding,
    /// Sign out of an added account (the desktop app has a button for it).
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    Remove(String),
    Refresh,
}

#[derive(Default)]
pub struct Switcher {
    /// The chosen row, by what it is: rows come and go as accounts answer.
    pub sel: Option<Row>,
    /// Clickable rows as last drawn in the terminal UI.
    pub hits: Vec<(Rect, usize)>,
    /// The first row in view (the terminal UI).
    pub top: usize,
    /// How far the list is scrolled (the desktop app), and whether it follows the chosen row, as it does until
    /// the wheel turns.
    pub scroll: f32,
    pub loose: bool,
}

/// What the switcher lists. `this`: this computer's name, for when no account knows it.
pub fn rows(v: &VisitState, adding: &Adding, this: &str) -> Vec<Row> {
    let here = v.accounts.iter().flat_map(|a| &a.places).find(|p| p.here);
    let mut rows = vec![Row::Here { name: here.map_or_else(|| this.to_string(), |p| p.name.clone()), system: here.map(|p| p.system.clone()).unwrap_or_default() }];
    for a in &v.accounts {
        let AccountPlaces { id, name, main, places, failure } = a;
        rows.push(Row::Account { id: id.clone(), name: name.clone(), main: *main });
        let others = rows.len();
        rows.extend(places.iter().filter(|p| !p.here).cloned().map(Row::Computer));
        match failure {
            Some(why) => rows.push(Row::Note(why.clone())),
            None if rows.len() == others => rows.push(Row::Note("No other computers on this account yet.".into())),
            None => {}
        }
    }
    if let Some(p) = &adding.pending {
        rows.push(Row::Approve { code: p.user_code.clone() });
    } else if v.checked {
        if let Some(why) = &adding.error {
            rows.push(Row::Note(why.clone()));
        }
        rows.push(Row::Add);
    }
    rows
}

impl Switcher {
    /// The chosen row's place in `rows`: the one chosen, else the first other computer that can be opened (what
    /// the switcher was opened for), else this computer.
    pub fn index(&self, rows: &[Row]) -> usize {
        let same = |a: &Row, b: &Row| match (a, b) {
            (Row::Computer(a), Row::Computer(b)) => a.id == b.id && a.account == b.account,
            (Row::Here { .. }, Row::Here { .. }) => true,
            (Row::Add | Row::Approve { .. }, Row::Add | Row::Approve { .. }) => true,
            _ => false,
        };
        self.sel
            .as_ref()
            .and_then(|sel| rows.iter().position(|r| r.picks() && same(r, sel)))
            .or_else(|| rows.iter().position(|r| matches!(r, Row::Computer(_)) && r.picks()))
            .unwrap_or(0)
    }

    pub fn step(&mut self, rows: &[Row], down: bool) {
        self.loose = false;
        let at = self.index(rows);
        let next = if down { (at + 1..rows.len()).find(|i| rows[*i].picks()) } else { (0..at).rev().find(|i| rows[*i].picks()) };
        self.sel = Some(rows[next.unwrap_or(at)].clone());
    }

    /// Choose row `i` and do what it's for.
    pub fn choose(&mut self, rows: &[Row], i: usize) -> Outcome {
        let Some(row) = rows.get(i).filter(|r| r.picks()) else { return Outcome::None };
        self.sel = Some(row.clone());
        match row {
            Row::Here { .. } => Outcome::Here,
            Row::Computer(p) => Outcome::Go(p.clone()),
            Row::Add => Outcome::Add,
            Row::Approve { .. } => Outcome::Approve,
            Row::Account { .. } | Row::Note(_) => Outcome::None,
        }
    }

    pub fn key(&mut self, k: KeyEvent, rows: &[Row]) -> Outcome {
        match k.code {
            KeyCode::Esc => Outcome::Close,
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.step(rows, true);
                Outcome::None
            }
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                self.step(rows, false);
                Outcome::None
            }
            KeyCode::Enter => self.choose(rows, self.index(rows)),
            KeyCode::Char(c @ '1'..='9') => match numbered(rows).nth(c as usize - '1' as usize) {
                Some(i) => self.choose(rows, i),
                None => Outcome::None,
            },
            KeyCode::Char('a') if rows.contains(&Row::Add) => Outcome::Add,
            KeyCode::Char('x') if rows.iter().any(|r| matches!(r, Row::Approve { .. })) => Outcome::StopAdding,
            KeyCode::Char('r') => Outcome::Refresh,
            _ => Outcome::None,
        }
    }
}

/// The rows 1-9 pick: the computers that can be switched to, this one first.
pub fn numbered(rows: &[Row]) -> impl Iterator<Item = usize> + '_ {
    rows.iter().enumerate().filter(|(_, r)| r.picks() && matches!(r, Row::Here { .. } | Row::Computer(_))).map(|(i, _)| i)
}

/// The terminal UI's drawing. `at`: the computer the browser was sent to, if any.
pub fn draw(f: &mut Frame, area: Rect, s: &mut Switcher, rows: &[Row], v: &VisitState, t: &Theme) {
    s.hits.clear();
    let inner = ui::popup(f, area, 72, (rows.len() as u16 + 5).min(24), &format!("{}switch computer", ui::lead("remote")), t);
    let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
    let room = inner.height.saturating_sub(2) as usize;
    let sel = s.index(rows);
    s.top = s.top.min(rows.len().saturating_sub(room)).clamp((sel + 1).saturating_sub(room), sel);
    let digits: Vec<usize> = numbered(rows).collect();
    let current = v.at.place();
    for (i, row) in rows.iter().enumerate().skip(s.top).take(room) {
        let r = Rect { y: inner.y + (i - s.top) as u16, height: 1, ..inner };
        let on = i == sel;
        let bar = Span::styled(if on { "▌" } else { " " }, ui::accent(t));
        let digit = Span::styled(digits.iter().position(|d| *d == i).filter(|n| *n < 9).map_or("  ".into(), |n| format!("{} ", n + 1)), muted(t));
        let name = |s: &str| Span::styled(format!("{s}  "), if on { ui::bold_accent(t) } else { ui::bold() });
        let mark = |here: bool| Span::styled(if here { "✓" } else { "" }, fg(t.good));
        let (left, right) = match row {
            Row::Here { name: n, .. } => (vec![bar, digit, name(n), Span::styled("this computer", muted(t))], vec![mark(current.is_none())]),
            Row::Computer(p) => match &p.blocked {
                None => (vec![bar, digit, name(&p.name), Span::styled(p.system.clone(), muted(t))], vec![mark(current.is_some_and(|c| c.id == p.id))]),
                Some(why) => (vec![bar, digit, Span::styled(format!("{}  {why}", p.name), muted(t))], vec![]),
            },
            Row::Account { name, .. } => (vec![Span::styled(name.clone(), fg(t.shine))], vec![]),
            Row::Note(text) => (vec![Span::raw("   "), Span::styled(ui::fit(text, inner.width.saturating_sub(4) as usize), muted(t))], vec![]),
            Row::Add => (vec![bar, Span::raw("+ "), name("Add an account")], vec![]),
            Row::Approve { code } => (vec![bar, Span::raw("◌ "), name("Approve in your browser"), Span::styled(code.clone(), fg(t.shine))], vec![]),
        };
        ui::line_lr(f, r, left, right);
        if row.picks() {
            s.hits.push((r, i));
        }
    }
    let account = if rows.contains(&Row::Add) { ("a", "add account") } else { ("x", "stop adding") };
    ui::hint_line(f, inner, &[("⏎", "open"), ("1-9", "pick + go"), account, ("esc", "close")], t);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bro_core::jsh::Pending;
    use crossterm::event::KeyModifiers;

    fn place(id: &str, name: &str, here: bool, blocked: Option<&str>) -> Place {
        Place { account: "org".into(), account_name: "Org".into(), id: id.into(), name: name.into(), system: "Windows".into(), here, blocked: blocked.map(str::to_string) }
    }

    fn state() -> VisitState {
        let mut v = VisitState { checked: true, ..Default::default() };
        v.accounts = vec![
            AccountPlaces { id: "org".into(), name: "Studio".into(), main: true, places: vec![place("me", "Desk", true, None)], failure: None },
            AccountPlaces { id: "dd".into(), name: "Harbor Studio".into(), main: false, places: vec![place("claims", "FRONT-DESK", false, None), place("dc", "BACK-OFFICE", false, Some("closed"))], failure: None },
        ];
        v
    }

    fn press(s: &mut Switcher, rows: &[Row], code: KeyCode) -> Outcome {
        s.key(KeyEvent::new(code, KeyModifiers::NONE), rows)
    }

    #[test]
    fn it_opens_on_the_first_computer_there_is_to_switch_to() {
        let rows = rows(&state(), &Adding::default(), "THIS-PC");
        assert_eq!(rows[0], Row::Here { name: "Desk".into(), system: "Windows".into() });
        assert_eq!(rows[2], Row::Note("No other computers on this account yet.".into()));
        assert_eq!(rows.last(), Some(&Row::Add));
        let mut s = Switcher::default();
        assert!(matches!(press(&mut s, &rows, KeyCode::Enter), Outcome::Go(p) if p.id == "claims"));
        // 1 is always this computer; a closed one has no number and can't be chosen
        assert!(matches!(press(&mut s, &rows, KeyCode::Char('1')), Outcome::Here));
        assert!(matches!(press(&mut s, &rows, KeyCode::Char('2')), Outcome::Go(p) if p.id == "claims"));
        assert!(matches!(press(&mut s, &rows, KeyCode::Char('3')), Outcome::None));
        let closed = rows.iter().position(|r| matches!(r, Row::Computer(p) if p.id == "dc")).unwrap();
        assert!(matches!(s.choose(&rows, closed), Outcome::None));
    }

    #[test]
    fn moving_skips_what_cant_be_chosen_and_stays_put_as_the_list_changes() {
        let v = state();
        let all = rows(&v, &Adding::default(), "");
        let mut s = Switcher::default();
        press(&mut s, &all, KeyCode::Down);
        assert_eq!(s.sel, Some(Row::Add), "past the closed computer");
        press(&mut s, &all, KeyCode::Down);
        assert_eq!(s.sel, Some(Row::Add), "the end");
        press(&mut s, &all, KeyCode::Up);
        press(&mut s, &all, KeyCode::Up);
        assert!(matches!(s.sel, Some(Row::Here { .. })));
        press(&mut s, &all, KeyCode::Down);
        // another account answers above it: the choice is still FRONT-DESK
        let mut more = v.clone();
        more.accounts.insert(0, AccountPlaces { id: "x".into(), name: "A".into(), places: vec![place("q", "Q", false, None)], ..Default::default() });
        let all = rows(&more, &Adding::default(), "");
        assert!(matches!(&all[s.index(&all)], Row::Computer(p) if p.id == "claims"));
    }

    #[test]
    fn adding_an_account_shows_the_code_then_what_went_wrong() {
        let v = state();
        let waiting = Adding { pending: Some(Pending { user_code: "ABCD-EFGH".into(), verification_uri: String::new(), verification_uri_complete: String::new(), expires_at: 0 }), ..Default::default() };
        assert_eq!(rows(&v, &waiting, "").last(), Some(&Row::Approve { code: "ABCD-EFGH".into() }));
        let failed = Adding { error: Some("The request was declined in the browser.".into()), ..Default::default() };
        let rows = rows(&v, &failed, "");
        assert_eq!(rows[rows.len() - 2..], [Row::Note("The request was declined in the browser.".into()), Row::Add]);
    }

    #[test]
    fn signed_out_there_is_this_computer_and_a_way_in() {
        let v = VisitState { checked: true, ..Default::default() };
        assert_eq!(rows(&v, &Adding::default(), "THIS-PC"), [Row::Here { name: "THIS-PC".into(), system: String::new() }, Row::Add]);
    }
}
