//! Prompts read from the live terminal, shared by desktop and mobile.
//! Numbered single-select menus can be drawn as buttons. Other interactive
//! forms keep their native terminal controls.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub question: String,
    pub context: Vec<String>,
    pub options: Vec<Opt>,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opt {
    pub key: String,
    pub label: String,
    pub detail: Option<String>,
    pub focused: bool,
}

/// Codex keeps asynchronous questions above its ordinary composer until this shortcut opens them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuedQuestions {
    pub count: usize,
    pub shortcut: QuestionShortcut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionShortcut {
    ShiftLeft,
    AltUp,
}

/// A live question queue, including when the normal composer and model footer follow it.
pub fn queued_questions(rows: &[String]) -> Option<QueuedQuestions> {
    let lines = lines(rows);
    let end = dialog_end(&lines);
    let tail = &lines[end.saturating_sub(32)..end];
    for (i, line) in tail.iter().enumerate().rev() {
        let Some(badge) = line.trim().strip_prefix("? ") else { continue };
        let badge = badge.to_lowercase();
        let mut words = badge.split_whitespace();
        let Some(count) = words.next().and_then(|s| s.parse::<usize>().ok()).filter(|n| *n > 0) else { continue };
        if !matches!(words.next(), Some("question" | "questions")) || words.next().is_some() { continue; }
        for n in 1..=3.min(tail.len() - i - 1) {
            let hint = tail[i + 1..=i + n].join(" ").split_whitespace().collect::<String>().to_lowercase();
            let shortcut = match hint.as_str() {
                "shift+←toanswer" | "shift+lefttoanswer" | "⇧←toanswer" => QuestionShortcut::ShiftLeft,
                "alt+uptoanswer" | "alt+↑toanswer" | "⌥↑toanswer" => QuestionShortcut::AltUp,
                _ => continue,
            };
            let trailer: Vec<&str> = tail[i + n + 1..].iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
            // New output or an open native editor supersedes an older queue; an ordinary composer does not.
            if let Some(first) = trailer.first()
                && (!first.starts_with(['›', '>']) || first.contains("Type your answer") || first.contains("Add notes")
                    || trailer.iter().any(|s| control_footer(s) || s.starts_with("• ")))
            {
                continue;
            }
            return Some(QueuedQuestions { count, shortcut });
        }
    }
    None
}

impl Choice {
    /// Cursor movement does not change the request; a new command, question,
    /// option or description does.
    pub fn same_request(&self, other: &Self) -> bool {
        self.question == other.question
            && self.context == other.context
            && self.options.len() == other.options.len()
            && self
                .options
                .iter()
                .zip(&other.options)
                .all(|(a, b)| a.key == b.key && a.label == b.label && a.detail == b.detail)
    }

    /// Move the visible cursor, then commit exactly once. A digit followed by
    /// Enter can answer two questions when the harness commits digits itself.
    pub fn response(&self, key: &str, application_cursor: bool) -> Option<String> {
        let target = self.options.iter().position(|o| o.key == key)?;
        let current = self.options.iter().position(|o| o.focused)?;
        let delta = target as isize - current as isize;
        let arrow = match (delta < 0, application_cursor) {
            (true, true) => "\x1bOA",
            (false, true) => "\x1bOB",
            (true, false) => "\x1b[A",
            (false, false) => "\x1b[B",
        };
        Some(format!("{}\r", arrow.repeat(delta.unsigned_abs())))
    }
}

/// The clock on a Claude question: with the question timer on, Bro's mod counts down above the question and answers
/// for you at zero (`claude-mod/hooks/questions`, which draws the line this reads).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Countdown {
    /// seconds to go
    pub left: u32,
    /// stopped while you answer
    pub paused: bool,
    /// how much of its bar is still filled, of [`COUNTDOWN_BAR`]
    pub filled: u32,
}

/// Cells in the countdown's bar (the mod's `BAR`).
const COUNTDOWN_BAR: u32 = 16;

impl Countdown {
    /// How long the question had, in seconds: one of the lengths Settings offers when the bar fits it.
    pub fn total(&self) -> u32 {
        if self.filled == 0 || self.left == 0 { return self.left.max(1); }
        let fits = |total: u32| total >= self.left && (f64::from(self.left) / f64::from(total) * f64::from(COUNTDOWN_BAR)).round() as u32 == self.filled;
        crate::claude_mod::TIMER_CHOICES.into_iter().find(|t| fits(*t)).unwrap_or_else(|| (self.left * COUNTDOWN_BAR).div_ceil(self.filled).max(self.left))
    }
}

/// The countdown over the question on screen, if it has one: "━━━━━━━━━━━━──── 1:28 then Claude goes with …" or
/// "… 1:14 paused while you answer …". Ask only about a screen that waits on you: a transcript can quote the line.
pub fn countdown(rows: &[String]) -> Option<Countdown> {
    let lines = lines(rows);
    let end = dialog_end(&lines);
    (end.saturating_sub(64)..end).rev().find_map(|i| {
        let line = lines[i].trim();
        let filled = line.chars().take_while(|c| *c == '━').count();
        let rest = line.trim_start_matches('━');
        let empty = rest.chars().take_while(|c| *c == '─').count();
        if filled + empty != COUNTDOWN_BAR as usize { return None; }
        let rest = rest.trim_start_matches('─').strip_prefix(' ')?;
        // a narrow pane wraps the words under the bar
        let (clock, words) = rest.split_once(' ').unwrap_or((rest, lines.get(i + 1).map_or("", |l| l.trim())));
        let left = match clock.split_once(':') {
            Some((m, s)) if s.len() == 2 => m.parse::<u32>().ok()?.checked_mul(60)?.checked_add(s.parse().ok()?)?,
            Some(_) => return None,
            None => clock.strip_suffix('s')?.parse().ok()?,
        };
        let paused = words.starts_with("paused");
        (paused || words.starts_with("then")).then_some(Countdown { left, paused, filled: filled as u32 })
    })
}

fn unframed(row: &str) -> &str {
    const FRAME: &[char] = &['│', '┃', '║', '╭', '╰', '╮', '╯', '▌', '▐'];
    let t = row.trim_end_matches(|c: char| FRAME.contains(&c) || c.is_whitespace());
    let edge = t.trim_start();
    if edge.starts_with(|c: char| FRAME.contains(&c)) {
        edge.trim_start_matches(|c: char| FRAME.contains(&c))
    } else {
        t
    }
}

fn indent(row: &str) -> usize {
    row.chars().take_while(|c| c.is_whitespace()).count()
}

pub fn option_key(line: &str) -> Option<String> {
    let rest = line.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '❯' | '>' | '›' | '●' | '○' | '│' | '┃' | '║')
    });
    let (number, label) = rest.split_once(['.', ')'])?;
    (!number.is_empty()
        && number.len() <= 2
        && number.chars().all(|c| c.is_ascii_digit())
        && !label.trim().is_empty())
    .then(|| number.to_string())
}

fn option(row: &str) -> Option<(String, usize, String, bool)> {
    let key = option_key(row)?;
    let col = row.find(&*key)?;
    let focused = row[..col]
        .chars()
        .any(|c| matches!(c, '❯' | '›' | '>' | '●'));
    Some((
        key.clone(),
        row[..col].chars().count(),
        row[col + key.len() + 1..].trim().to_string(),
        focused,
    ))
}

fn is_hint(row: &str) -> bool {
    let l = row.trim().to_lowercase();
    l.starts_with("tab to ")
        || [
            "enter to",
            "esc to",
            "arrow keys",
            "to navigate",
            "to cancel",
            "to select",
            "to confirm",
            "ctrl+g to edit in",
            "enter select",
            "enter confirm",
            "enter continue",
        ]
        .iter()
        .any(|m| l.contains(m))
}

fn is_rule(row: &str) -> bool {
    let t = row.trim();
    !t.is_empty()
        && t.chars().all(|c| {
            matches!(
                c,
                '─' | '━'
                    | '═'
                    | '-'
                    | '╌'
                    | '┄'
                    | '╭'
                    | '╮'
                    | '╰'
                    | '╯'
                    | '┌'
                    | '┐'
                    | '└'
                    | '┘'
            )
        })
}

fn lines(rows: &[String]) -> Vec<&str> {
    rows.iter().map(|r| unframed(r)).collect()
}

fn dialog_end(lines: &[&str]) -> usize {
    let end = lines
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .map_or(0, |i| i + 1);
    // Claude can draw a named session divider and its counted task panel below
    // the controls. Only that bounded trailer is allowed, never arbitrary output.
    if let Some(divider) = (0..end)
        .rev()
        .find(|&i| lines[i].trim().starts_with("───") && !is_rule(lines[i]))
    {
        let previous = lines[..divider].iter().rev().find(|l| !l.trim().is_empty());
        let trailer = &lines[divider + 1..end];
        let task_panel = trailer.iter().all(|l| {
            let l = l.trim();
            l.is_empty()
                || l.starts_with(['◻', '◼', '✔'])
                || l.starts_with("… +")
                || (l.starts_with(|c: char| c.is_ascii_digit())
                    && l.contains(" task")
                    && l.contains("done")
                    && l.contains("open"))
        });
        if previous.is_some_and(|l| is_hint(l)) && task_panel {
            return divider;
        }
    }
    end
}

fn complex(lines: &[&str]) -> bool {
    let lower = lines
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    // These controls belong to checkbox forms, interview editors, MCP forms,
    // or Codex's question stack. Keep the actual editor visible and usable.
    (lower.contains("space")
        && (lower.contains("to toggle")
            || lower.contains("to select")
            || lower.contains("space select")))
        || lower.contains("enter to submit answer")
        || lower.contains("enter to submit all")
        || lower.contains("enter submit")
        || lower.contains("to add notes")
        || lower.contains("to clear notes")
        || lower.contains("requests your input")
        || lower.contains("review your answers")
        || lines.iter().any(|l| {
            let t =
                l.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '❯' | '›' | '>'));
            t.starts_with("[ ]")
                || t.starts_with("[x]")
                || t.starts_with("[✓]")
                || option(l).is_some_and(|o| {
                    let label = o.2.to_lowercase();
                    label.contains("(disabled)")
                        || label.contains("(unavailable)")
                        || label.starts_with("[ ]")
                        || label.starts_with("[x]")
                        || label.starts_with("[✓]")
                        || label.starts_with(['☐', '☑', '◻', '◼'])
                })
                || (l.trim_start().starts_with(['❯', '›', '>'])
                    && (t.starts_with("Type your answer") || t.starts_with("Add notes")))
        })
}

/// A complete, focused single-select menu at the live bottom of the screen.
pub fn choice(rows: &[String]) -> Option<Choice> {
    let lines = lines(rows);
    let end = dialog_end(&lines);
    numbered_choice(&lines, end).or_else(|| plain_choice(&lines, end))
}

/// Claude Code's dialogs without numbers ("❯ No, exit" over "Yes, I trust this folder"), which close with exactly
/// "enter to confirm · esc to cancel". Options get their place as their key. Anything looser (a form, a list that
/// scrolls or filters, a menu with other controls) stays in the terminal.
fn plain_choice(lines: &[&str], end: usize) -> Option<Choice> {
    let footer = end.checked_sub(1)?;
    let hint = lines[footer].trim();
    let mut controls = hint.split(['·', '|']).map(|part| part.trim().to_lowercase());
    if controls.next().as_deref() != Some("enter to confirm") || controls.next().as_deref() != Some("esc to cancel") || controls.next().is_some() {
        return None;
    }
    let start = end.saturating_sub(64);
    let last = (start..footer).rev().find(|&i| !lines[i].trim().is_empty())?;
    let first = (start..=last).rev().take_while(|&i| !lines[i].trim().is_empty()).last()?;
    if complex(&lines[start..end]) {
        return None;
    }
    let label = |i: usize| lines[i].trim_start().trim_start_matches(['❯', '›']).trim();
    let column = |i: usize| lines[i].chars().take_while(|c| c.is_whitespace() || matches!(c, '❯' | '›')).count();
    let focused = |i: usize| lines[i].trim_start().starts_with(['❯', '›']);
    let col = column(first);
    let mut options: Vec<Opt> = vec![];
    for i in first..=last {
        if label(i).is_empty() || label(i).starts_with(['↑', '↓', '…', '⌕']) || column(i) < col {
            return None;
        }
        if column(i) == col {
            options.push(Opt { key: (options.len() + 1).to_string(), label: label(i).to_string(), detail: None, focused: focused(i) });
        } else {
            let detail = &mut options.last_mut()?.detail;
            *detail = Some(detail.take().map_or_else(|| label(i).to_string(), |d| format!("{d} {}", label(i))));
        }
    }
    if !(2..=6).contains(&options.len()) || options.iter().filter(|o| o.focused).count() != 1 {
        return None;
    }
    // The dialog runs from its rule (or the top of what's read) down to the options: its first line asks, the
    // rest explains.
    let top = (start..first).rev().find(|&i| is_rule(lines[i])).map_or(start, |i| i + 1);
    let mut said = lines[top..first].iter().map(|l| l.trim()).filter(|l| !l.is_empty()).map(str::to_string);
    let question = said.next()?;
    let context: Vec<String> = said.collect();
    let context = context[context.len().saturating_sub(6)..].to_vec();
    Some(Choice { question, context, options, hint: Some(hint.to_string()) })
}

/// The option that accepts the folder in Claude Code's trust dialog (its place in `options`). Its wording, order,
/// numbering and starting option have all changed between versions, so only what it says counts.
pub fn claude_folder_trust(choice: &Choice) -> Option<usize> {
    let [a, b] = choice.options.as_slice() else { return None };
    let asks = std::iter::once(&choice.question).chain(&choice.context).any(|l| l.to_lowercase().contains("trust"));
    let accepts = |o: &Opt| matches!(o.label.to_lowercase().as_str(), "yes, i trust this folder" | "yes, proceed");
    let leaves = |o: &Opt| o.label.eq_ignore_ascii_case("no, exit");
    match (asks, accepts(a) && leaves(b), leaves(a) && accepts(b)) {
        (true, true, _) => Some(0),
        (true, _, true) => Some(1),
        _ => None,
    }
}

fn numbered_choice(lines: &[&str], end: usize) -> Option<Choice> {
    let start = end.saturating_sub(64);
    let opts: Vec<usize> = (start..end)
        .filter(|&i| option_key(lines[i]).is_some())
        .collect();
    if opts.len() < 2 || complex(&lines[start..end]) {
        return None;
    }
    let &last = opts.last()?;
    let col = option(lines[last])?.1;
    if !(last + 1..end).all(|i| {
        lines[i].trim().is_empty()
            || is_hint(lines[i])
            || is_rule(lines[i])
            || indent(lines[i]) > col + 1
    }) {
        return None;
    }
    let mut group = vec![last];
    let mut at = last;
    while let Some(&prev) = opts.iter().rev().find(|&&j| j < at) {
        let col = option(lines[prev])?.1;
        if (prev + 1..at).all(|k| lines[k].trim().is_empty() || indent(lines[k]) > col + 1) {
            group.push(prev);
            at = prev;
        } else {
            break;
        }
    }
    group.reverse();
    let mut options = vec![];
    for (n, &i) in group.iter().enumerate() {
        let (key, col, label, focused) = option(lines[i])?;
        let until = group.get(n + 1).copied().unwrap_or(end);
        let detail: Vec<&str> = (i + 1..until)
            .map(|k| lines[k])
            .take_while(|l| !l.trim().is_empty())
            .filter(|l| indent(l) > col + 1 && !is_hint(l))
            .map(str::trim)
            .collect();
        options.push(Opt {
            key,
            label,
            detail: (!detail.is_empty()).then(|| detail.join(" ")),
            focused,
        });
    }
    if options.len() < 2
        || !options
            .iter()
            .enumerate()
            .all(|(i, o)| o.key == (i + 1).to_string())
        || !options.iter().any(|o| o.focused)
    {
        return None;
    }
    let mut q = group[0];
    while q > start && lines[q - 1].trim().is_empty() {
        q -= 1;
    }
    let mut question_start = q.saturating_sub(1);
    while question_start > start
        && !lines[question_start - 1].trim().is_empty()
        && !is_rule(lines[question_start - 1])
    {
        question_start -= 1;
    }
    let question = lines[question_start..q]
        .iter()
        .map(|l| l.trim())
        .collect::<Vec<_>>()
        .join(" ");
    let mut context = vec![];
    let mut k = question_start;
    while k > start && context.len() < 6 {
        k -= 1;
        if is_rule(lines[k]) {
            break;
        }
        if !lines[k].trim().is_empty() {
            context.push(lines[k].trim().to_string());
        }
    }
    context.reverse();
    let hint = (last + 1..end)
        .map(|i| lines[i].trim())
        .find(|l| is_hint(l))
        .map(str::to_string);
    Some(Choice {
        question,
        context,
        options,
        hint,
    })
}

/// Native editors and menus still need attention even when there is no button
/// card. Ordinary prose, old menus above an input prompt, and a busy status do not.
pub fn waiting(rows: &[String]) -> bool {
    choice(rows).is_some() || queued_questions(rows).is_some() || native_waiting(rows)
}

/// Check for native controls after ruling out a choice or queue.
pub fn native_waiting(rows: &[String]) -> bool {
    let lines = lines(rows);
    let end = dialog_end(&lines);
    let tail = &lines[end.saturating_sub(32)..end];
    let nonempty: Vec<_> = tail
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !is_rule(l))
        .collect();
    let Some(last) = nonempty.last() else {
        return false;
    };
    // A newer empty composer supersedes old question text above it. Native
    // question editors have an explicit submit/cancel footer after their input.
    if let Some(input) = nonempty.iter().rposition(|l| matches!(*l, "❯" | "›" | ">"))
        && !nonempty[input + 1..].iter().any(|l| control_footer(l))
    {
        return false;
    }
    if control_footer(last) {
        return true;
    }
    // In narrow panes a footer can wrap onto rows with no key at their start.
    for count in 2..=3.min(nonempty.len()) {
        let footer = &nonempty[nonempty.len() - count..];
        if footer[1..].iter().all(|l| {
            l.split_whitespace().all(|w| {
                let word = w
                    .trim_matches(|c: char| !c.is_alphanumeric())
                    .to_ascii_lowercase();
                word.is_empty()
                    || [
                        "enter",
                        "esc",
                        "tab",
                        "space",
                        "to",
                        "or",
                        "submit",
                        "answer",
                        "all",
                        "cancel",
                        "interrupt",
                        "confirm",
                        "select",
                        "toggle",
                        "clear",
                        "add",
                        "notes",
                        "navigate",
                        "arrow",
                        "keys",
                        "main",
                        "prompt",
                        "skip",
                        "continue",
                        "question",
                        "prev",
                        "next",
                    ]
                    .contains(&word.as_str())
            })
        }) && control_footer(&footer.join(" "))
        {
            return true;
        }
    }
    if last.ends_with("to answer")
        && (last.contains("alt+")
            || last.contains("⌥")
            || last.contains("shift+")
            || last.contains("⇧"))
    {
        return true;
    }
    if ["(y/n)", "[y/n]", "(y/n)?", "[y/n]?"]
        .iter()
        .any(|m| last.to_lowercase().ends_with(m))
    {
        return true;
    }
    let lower = nonempty.join(" ").to_lowercase();
    if lower.contains("requests your input") && lower.contains("esc to cancel") {
        return true;
    }
    // A clipped menu may expose just one of its numbered rows.
    nonempty
        .iter()
        .rev()
        .take(8)
        .any(|l| option(l).is_some_and(|o| o.3))
        && !last.to_lowercase().contains("esc to interrupt")
}

fn control_footer(line: &str) -> bool {
    let l = line.trim().to_lowercase();
    let starts = [
        "enter ",
        "press enter ",
        "esc ",
        "tab ",
        "ctrl+",
        "shift+",
        "space ",
        "use arrow",
        "arrow",
        "↑",
        "←",
        "⏎",
    ]
    .iter()
    .any(|p| l.starts_with(p));
    starts
        && [
            "to confirm",
            "to select",
            "to submit",
            "to cancel",
            "to continue",
            "to close",
            "to toggle",
            "to amend",
            "to explain",
            "to edit in",
            "enter submit",
            "enter select",
            "enter continue",
            "esc cancel",
            "space select",
        ]
        .iter()
        .any(|p| l.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rows(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    #[test]
    fn a_claude_questions_countdown_reads_from_the_line_the_mod_draws_over_it() {
        let screen = include_str!("../tests/fixtures/claude-question-timer.txt");
        let now = countdown(&rows(screen)).unwrap();
        assert_eq!((now.left, now.paused, now.total()), (88, false, 120));
        // the question itself reads the same with the clock over it, so its card and its id hold still
        let asked = choice(&rows(screen)).unwrap();
        assert_eq!(asked.question, "Which colour should the button be?");
        assert!(!asked.context.iter().any(|l| l.contains('━')));

        let running = "━━━━━━━━━━━━──── 1:28 then Claude goes with its best judgement";
        let with = |line: &str| countdown(&rows(&screen.replace(running, line)));
        let paused = with("━━━━━━━━━━────── 1:14 paused while you answer · runs again after a minute idle").unwrap();
        assert_eq!((paused.left, paused.paused, paused.total()), (74, true, 120));
        let ending = with("━━━───────────── 5s then Claude goes with its best judgement").unwrap();
        assert_eq!((ending.left, ending.total()), (5, 30));
        assert_eq!(with("──────────────── 0s then Claude goes with its best judgement").unwrap().left, 0);
        assert_eq!(with("━━━━━━━━━━━━━━━━ 45s\nthen Claude goes with\nits best judgement").unwrap().total(), 45, "a narrow pane, a length of your own");
        // nothing else on a screen is a countdown
        assert_eq!(with(""), None);
        assert_eq!(with("────────────────────────"), None);
        assert_eq!(with("━━━━━━━━━━━━──── 88% then done"), None);
        assert_eq!(with("━━━━──── 23s then Claude goes with its best judgement"), None);
    }

    #[test]
    fn codex_queued_questions_survive_the_normal_composer_and_footer() {
        let screen = include_str!("../tests/fixtures/codex-queued-question.txt");
        for (text, count, shortcut) in [
            (screen.to_string(), 1, QuestionShortcut::ShiftLeft),
            (screen.replace("1 question", "3 questions"), 3, QuestionShortcut::ShiftLeft),
            (screen.replace("shift+← to answer", "shift+← to\nanswer"), 1, QuestionShortcut::ShiftLeft),
            (screen.replace("shift+← to answer", "alt+up to answer"), 1, QuestionShortcut::AltUp),
            (screen.replace("› Ask Codex to do anything", "›"), 1, QuestionShortcut::ShiftLeft),
        ] {
            assert_eq!(queued_questions(&rows(&text)), Some(QueuedQuestions { count, shortcut }));
            assert!(waiting(&rows(&text)), "the normal composer must not hide queued questions");
            assert!(choice(&rows(&text)).is_none(), "opening a queue is not an answer");
        }
    }

    #[test]
    fn stale_or_open_question_queues_are_not_actionable() {
        for screen in [
            "? 0 questions\nshift+← to answer\n› Ask Codex to do anything",
            "? 1 question\nshift+← to answer\nNew output\n› Ask Codex to do anything",
            "? 1 question\nshift+← to answer\nQuestion 1/2\n› Type your answer\nenter to submit answer | esc to interrupt",
            "? 1 question\nshift+← to answer\n› Type your answer\nenter to submit answer | esc to interrupt",
            "? 1 question\nshift+← to answer\n› Ask Codex to do anything\n• Working (2s • esc to interrupt)",
            "› Ask Codex to do anything\nGPT-6.1-Sol max\n? for shortcuts",
        ] {
            assert!(queued_questions(&rows(screen)).is_none(), "{screen}");
        }
    }

    #[test]
    fn single_select_accepts_frames_wrapping_parentheses_and_any_cursor() {
        for cursor in 1..=3 {
            let screen = format!(
                "╭────────────────────╮\n│ Approve this plan? │\n│ {} 1) Approve │\n│      Keep the tests │\n│ {} 2) Edit │\n│ {} 3) Cancel │\n│ Enter to confirm · Esc to cancel │\n╰────────────────────╯",
                if cursor == 1 { "❯" } else { " " },
                if cursor == 2 { "❯" } else { " " },
                if cursor == 3 { "❯" } else { " " }
            );
            let c = choice(&rows(&screen)).unwrap();
            assert!(c.options[cursor - 1].focused);
            assert_eq!(c.options[0].detail.as_deref(), Some("Keep the tests"));
            assert!(waiting(&rows(&screen)));
            let indented = screen
                .lines()
                .map(|l| format!("  {l}"))
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(
                choice(&rows(&indented)).unwrap(),
                c,
                "the frame's outer margin is not option indentation"
            );
        }
    }

    #[test]
    fn native_forms_remain_actionable_without_fake_single_select_buttons() {
        for screen in [
            "Which features?\n❯ [ ] Logging\n  [x] Metrics\nSpace to toggle · Enter to confirm · Esc to cancel",
            "Which features?\n❯ 1. [ ] Logging\n  2. [x] Metrics\nSpace to select · Enter to confirm · Esc to cancel",
            "Which features?\n❯ 1. [ ] Logging\n  2. [X] Metrics\nEnter to confirm · Esc to cancel",
            "MCP server \"demo\" requests your input\nName: \n❯ Accept\n  Decline\nEsc to cancel",
            "Question 1/2\nWhere should files go?\n› Type your answer\nenter to submit answer | esc to interrupt",
            "Question 1/2\nWhere should files go?\n› Type your answer\nenter to submit\nanswer | esc to interrupt",
            "Trust this folder?\n❯ Trust and continue\n  Exit\nPress enter to continue",
            "Question 1/2\nChoose one\n› 1. One\n  2. Two\ntab to add notes | enter to submit answer | esc to interrupt",
            "1 of 2\nChoose one\n› 1. One\n  2. Other\nenter submit · esc skip · tab main prompt",
            "? 2 questions\nalt+up to answer",
            "Update available · 1.0 to 2.0\n❯ Update now\n  Skip\nenter continue · esc skip",
            "Type a response\n❯\nEnter to confirm · Esc to cancel",
        ] {
            assert!(
                choice(&rows(screen)).is_none(),
                "must use the native editor: {screen}"
            );
            assert!(waiting(&rows(screen)), "must stay visible: {screen}");
        }
    }

    #[test]
    fn claude_dialogs_without_numbers_are_choices() {
        let screen = include_str!("../tests/fixtures/claude-folder-trust.txt");
        let c = choice(&rows(screen)).unwrap();
        assert_eq!(c.question, "Trust this folder?");
        assert_eq!(c.options.iter().map(|o| (o.key.as_str(), o.label.as_str(), o.focused)).collect::<Vec<_>>(),
            [("1", "No, exit", true), ("2", "Yes, I trust this folder", false)]);
        assert!(c.context.iter().any(|l| l == "Files here can run code without asking."), "{:?}", c.context);
        assert_eq!(c.response("2", false).as_deref(), Some("\x1b[B\r"));
        assert!(waiting(&rows(screen)));
        let moved = choice(&rows(&screen.replace("❯ No", "  No").replace("  Yes", "❯ Yes"))).unwrap();
        assert!(c.same_request(&moved), "moving the cursor keeps the request");
        assert!(moved.options[1].focused);
        // Under a session's earlier output, and answered (the composer is back).
        assert_eq!(choice(&rows(&format!("Earlier output\n\n{screen}"))).unwrap(), c);
        assert!(choice(&rows(&format!("{screen}\n❯ \n? for shortcuts"))).is_none());
    }

    #[test]
    fn a_plain_menu_needs_the_exact_footer_one_cursor_and_a_whole_list() {
        let menu = |options: &str, footer: &str| format!("Pick one\n\n{options}\n\n{footer}");
        let footer = "Enter to confirm · Esc to cancel";
        let c = choice(&rows(&menu("❯ Keep it\n    as it is\n  Replace it", footer))).unwrap();
        assert_eq!(c.options[0].detail.as_deref(), Some("as it is"));
        assert_eq!(c.options[1].label, "Replace it");
        for screen in [
            menu("❯ Keep it\n  Replace it", "Enter to confirm · Tab to amend · Esc to cancel"),
            menu("❯ Keep it\n  Replace it", "Enter to confirm"),
            menu("  Keep it\n  Replace it", footer),
            menu("❯ Keep it", footer),
            menu("❯ Keep it\n  Replace it\n  ↓ 12 more below", footer),
            menu("❯ [ ] Keep it\n  [x] Replace it", footer),
            menu("❯ 1\n  2\n  3\n  4\n  5\n  6\n  7", footer),
        ] {
            assert!(choice(&rows(&screen)).is_none(), "{screen}");
        }
    }

    #[test]
    fn claudes_folder_trust_is_known_by_what_it_says_in_any_version() {
        let trust = |screen: &str| choice(&rows(screen)).as_ref().and_then(claude_folder_trust);
        let now = include_str!("../tests/fixtures/claude-folder-trust.txt");
        assert_eq!(trust(now), Some(1));
        assert_eq!(trust("Do you trust the files in this folder?\n\n❯ 1. Yes, I trust this folder\n  2. No, exit\n\nEnter to confirm · Esc to cancel"), Some(0));
        assert_eq!(trust("Do you trust the files in this folder?\n\n❯ 1. Yes, proceed\n  2. No, exit\n\nEnter to confirm · Esc to exit"), Some(0));
        for other in [
            now.replace("Yes, I trust this folder", "Yes, I accept"),
            now.replace("No, exit", "No, keep planning"),
            "Bypass permissions?\n\n❯ No, exit\n  Yes, I accept\n\nenter to confirm · esc to cancel".to_string(),
            "Run rm -rf?\n\n❯ 1. Yes, proceed\n  2. No, exit\n\nEnter to confirm · Esc to cancel".to_string(),
        ] {
            assert_eq!(trust(&other), None, "{other}");
        }
    }

    #[test]
    fn stale_menus_and_numbered_prose_are_not_actionable() {
        for screen in [
            "Steps:\n1. Read\n2. Edit",
            "Continue?\n❯ 1. Yes\n  2. No\nEnter to confirm\n❯",
            "Continue?\n❯ 1. Yes\n  2. No\nEnter to confirm\n❯\n⏵⏵ bypass permissions on (shift+tab to cycle)",
            "The documentation says Enter to confirm and Esc to cancel.",
            "Working again\nesc to interrupt",
        ] {
            assert!(!waiting(&rows(screen)), "{screen}");
            assert!(choice(&rows(screen)).is_none(), "{screen}");
        }
    }

    #[test]
    fn counted_task_trailers_do_not_hide_a_live_menu() {
        let screen = "Continue?\n❯ 1. Yes\n  2. No\nEnter to confirm · Esc to cancel\n─── My session ───\n  2 tasks (1 done, 1 open)\n  ✔ Read the code\n  ◻ Fix the prompt";
        assert!(choice(&rows(screen)).is_some());
        assert!(choice(&rows(&format!("{screen}\nNew agent output"))).is_none());
    }

    #[test]
    fn answering_moves_the_cursor_and_commits_once_in_both_terminal_modes() {
        let c = choice(&rows("Pick one\n❯ 1. One\n  2. Two\n  3. Three")).unwrap();
        assert_eq!(c.response("1", false).as_deref(), Some("\r"));
        assert_eq!(c.response("3", false).as_deref(), Some("\x1b[B\x1b[B\r"));
        assert_eq!(c.response("2", true).as_deref(), Some("\x1bOB\r"));
        let next = choice(&rows("Pick one\n  1. One\n❯ 2. Two\n  3. Three")).unwrap();
        assert!(c.same_request(&next));
        assert_eq!(next.response("1", false).as_deref(), Some("\x1b[A\r"));
        assert!(
            !c.same_request(
                &choice(&rows(
                    "A different question\n❯ 1. One\n  2. Two\n  3. Three"
                ))
                .unwrap()
            )
        );
        assert!(c.response("4", false).is_none());
    }
}
