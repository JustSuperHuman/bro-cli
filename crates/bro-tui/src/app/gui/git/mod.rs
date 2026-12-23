//! The desktop Git panel. Disk and network work goes through the worker below.
//! Nothing from a previous session can update a different checkout's panel.
mod draw;
mod message;
mod repo;
mod review;
#[cfg(test)]
mod tests;

use super::{App, Gui, actions::GitEntry, window};
use crate::{alerts::Kind, pane::PaneId, textarea::TextArea};
use bro_gfx::{Point, Rect};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as Mods};
use repo::{Branch, Op, PullRequest, Repo};
use review::{Review, Source};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Changes,
    History,
    Compare,
    Branches,
    Stashes,
    Pulls,
    Actions,
    Commit,
    Worktree,
    Remote,
    Publish,
    PullRequest,
    Stash,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum After {
    #[default]
    Local,
    Push,
    PullRequest,
}

impl After {
    fn label(self) -> &'static str {
        match self {
            Self::Local => "Commit",
            Self::Push => "Commit & push",
            Self::PullRequest => "Commit, push & PR",
        }
    }
}

#[derive(Clone, Debug)]
enum Target {
    Close,
    Refresh,
    Expand,
    Page(Page),
    Select(Source),
    Commit(After),
    Run(Op),
    Discard,
    Confirm,
    EditMessage,
    Cancel,
    Submit,
    Field(usize),
    StartWorktree(String),
    OpenWorktree(PathBuf),
    OpenFile,
    Copy,
    Split,
    Spaces,
    Maximize,
    PullUrl(String),
    Dismiss,
    CopyMessage,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Badge {
    pub branch: String,
    pub changed: usize,
    pub ahead: usize,
    pub behind: usize,
    pub open: bool,
}

#[derive(Debug)]
enum Notice {
    Success(String),
    Skipped { summary: String, paths: Vec<String> },
    Error(String),
}

impl Notice {
    fn full_text(&self) -> String {
        match self {
            Self::Skipped { summary, paths } => format!("{summary}\n\n{}", paths.join("\n")),
            Self::Success(text) | Self::Error(text) => text.clone(),
        }
    }
}

enum Answer {
    Scan(Box<Repo>, bool),
    Review(Source, bool, Review),
    Wrote(Op, Notice),
    Draft(Op),
    Pulls(Vec<PullRequest>),
}

enum Task {
    Scan,
    Review(Source, bool),
    Pulls,
    Generate(Arc<AtomicBool>),
    Write(&'static str),
}

impl Task {
    fn label(&self) -> &'static str {
        match self {
            Self::Scan => "Checking Git",
            Self::Review(..) => "Loading diff",
            Self::Pulls => "Loading pull requests",
            Self::Generate(_) => "Writing commit message",
            Self::Write(label) => label,
        }
    }

    fn is_write(&self) -> bool {
        matches!(self, Self::Write(_))
    }
}

struct Job {
    cwd: PathBuf,
    started: Instant,
    task: Task,
    rx: mpsc::Receiver<anyhow::Result<Answer>>,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct View {
    page: Page,
    after: After,
    base: String,
    inputs: [TextArea; 3],
    field: Option<usize>,
    field_hits: Vec<FieldLine>,
    message_cols: usize,
    caret: Option<Rect>,
    confirm: Option<Op>,
    list: Rect,
    diff: Rect,
    list_scroll: f32,
    diff_scroll: f32,
    horizontal: f32,
    list_end: f32,
    diff_end: f32,
    wide: bool,
    full_diff: bool,
    split: bool,
    ignore_spaces: bool,
    selected: Option<Source>,
    review: Option<Review>,
    review_error: Option<String>,
    message: Option<Notice>,
    pulls: Option<Vec<PullRequest>>,
    targets: Vec<Target>,
}

struct FieldLine {
    field: usize,
    text: super::kit::TextBox,
    origin: Point,
    start: usize,
    scale: f32,
}

pub(super) struct Panel {
    pub open: bool,
    pub focused: bool,
    pub bounds: Rect,
    pub floating: bool,
    cwd: Option<PathBuf>,
    repo: Option<Arc<Repo>>,
    detailed: bool,
    next: Instant,
    job: Option<Job>,
    wake: Wake,
    view: View,
    // A draft belongs to one checkout. Switching tabs mustn't put it on another branch.
    drafts: std::collections::HashMap<(PathBuf, String), String>,
}

fn folder(app: &App, open: bool) -> Option<PathBuf> {
    if app.svc.is_demo() {
        return None;
    }
    if app.side_focus && !open {
        return None;
    }
    if !app.side_focus
        && let Some(term) = app
            .focused()
            .and_then(|id| app.panes.get(&id))
            .and_then(|p| p.as_term_ref())
    {
        if term.meta.project.key == crate::panes::term::ORCHESTRATOR_KEY {
            return None;
        }
        return Some(term.meta.cwd.clone());
    }
    open.then(|| app.preferred_dir()).flatten()
}

impl Panel {
    pub fn new(wake: Wake) -> Self {
        Self {
            open: false,
            focused: false,
            bounds: Rect::ZERO,
            floating: false,
            cwd: None,
            repo: None,
            detailed: false,
            next: Instant::now(),
            job: None,
            wake,
            view: View::default(),
            drafts: Default::default(),
        }
    }

    fn busy(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|j| j.task.is_write() || matches!(j.task, Task::Generate(_)))
    }

    fn generating(&self) -> bool {
        self.job.as_ref().is_some_and(|j| matches!(j.task, Task::Generate(_)))
    }

    fn cancel_generation(&mut self) {
        if let Some(Task::Generate(cancel)) = self.job.as_ref().map(|j| &j.task) {
            // Stop before sending when possible. Dropping the receiver also
            // discards a reply that's already in flight.
            cancel.store(true, Ordering::Relaxed);
            self.job = None;
            self.view.field = Some(0);
            self.refresh();
        }
    }

    pub fn covers_sessions(&self) -> bool {
        self.open && self.view.wide
    }

    pub fn caret(&self) -> Option<Rect> {
        self.focused.then_some(self.view.caret).flatten()
    }

    pub fn badge(&self) -> Option<Badge> {
        let repo = self.repo.as_ref().filter(|r| r.initialized)?;
        Some(Badge {
            branch: repo.branch_label(),
            changed: repo.changed(),
            ahead: repo.ahead,
            behind: repo.behind,
            open: self.open,
        })
    }

    fn save_draft(&mut self) {
        if self.view.page == Page::Commit
            && let Some(repo) = &self.repo
        {
            let key = (repo.root.clone(), repo.branch.clone());
            let text = self.view.inputs[0].text();
            if text.is_empty() {
                self.drafts.remove(&key);
            } else {
                self.drafts.insert(key, text.into());
            }
        }
    }

    pub fn close(&mut self) {
        self.cancel_generation();
        self.save_draft();
        self.open = false;
        self.focused = false;
        self.bounds = Rect::ZERO;
        self.floating = false;
        self.view.confirm = None;
        self.view.wide = false;
        self.view.targets.clear();
    }

    fn show(&mut self) {
        self.focused = true;
        if !self.open {
            self.open = true;
            self.refresh();
        }
    }

    fn refresh(&mut self) {
        self.next = Instant::now();
        if !self.busy() {
            self.job = None;
        }
        self.view.review_error = None;
    }

    fn start(&mut self, kind: Task, task: impl FnOnce() -> anyhow::Result<Answer> + Send + 'static) {
        let Some(cwd) = self.cwd.clone() else { return };
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake = self.wake.clone();
        let result = std::thread::Builder::new().name("bro-git".into()).spawn(move || {
            let _ = tx.send(task());
            wake();
        });
        if let Err(e) = result {
            self.view.message = Some(Notice::Error(e.to_string()));
            return;
        }
        self.job = Some(Job {
            cwd,
            started: Instant::now(),
            task: kind,
            rx,
        });
    }

    fn scan(&mut self) {
        let Some(dir) = self.cwd.clone() else { return };
        let detailed = self.open;
        self.start(Task::Scan, move || {
            Ok(Answer::Scan(Box::new(repo::scan(&dir, detailed)?), detailed))
        });
    }

    fn select(&mut self, source: Option<Source>) {
        let v = &mut self.view;
        if v.selected != source {
            v.selected = source;
            v.diff_scroll = 0.0;
            v.horizontal = 0.0;
            v.review = None;
            v.review_error = None;
            v.full_diff &= v.selected.is_some();
        }
    }

    fn accept(&mut self, repo: Repo, detailed: bool) {
        if let Some(old) = &self.repo
            && (old.branch != repo.branch
                || old.root != repo.root
                || (detailed && self.detailed && old.github != repo.github))
        {
            self.save_draft();
            self.view = View {
                message: self.view.message.take(),
                ..Default::default()
            };
        }
        if detailed {
            let current = self.view.selected.as_ref();
            let selected = match self.view.page {
                Page::Changes | Page::Commit => {
                    let selected = if let Some(Source::File(f)) = current {
                        repo.files
                            .iter()
                            .find(|new| new.path == f.path && new.staged == f.staged)
                            .or_else(|| repo.files.iter().find(|new| new.path == f.path))
                    } else {
                        None
                    };
                    selected.or_else(|| repo.files.first()).cloned().map(Source::File)
                }
                Page::History if current.is_none() => repo.history.first().map(|c| Source::Commit(c.id.clone())),
                Page::Stashes if current.is_none() => repo.stashes.first().map(|(id, _)| Source::Stash(id.clone())),
                _ => self.view.selected.clone(),
            };
            self.select(selected);
        }
        let first = self.repo.is_none();
        self.repo = Some(Arc::new(repo));
        if first && detailed && self.view.page != Page::Changes {
            self.go(self.view.page);
        }
        self.detailed = detailed;
        self.next = Instant::now() + Duration::from_secs(if self.open { 5 } else { 15 });
    }

    fn load_review(&mut self) {
        let Some(source) = self.view.selected.clone() else {
            return;
        };
        let Some(repo) = &self.repo else { return };
        let root = repo.root.clone();
        let ignore = self.view.ignore_spaces;
        self.start(Task::Review(source.clone(), ignore), move || {
            let review = review::load(&root, &source, ignore)?;
            Ok(Answer::Review(source, ignore, review))
        });
    }

    fn load_pulls(&mut self) {
        if let Some(repo) = self.repo.clone() {
            self.start(Task::Pulls, move || Ok(Answer::Pulls(repo::pull_requests(&repo)?)));
        }
    }

    /// Called after each event batch. Only poll the focused checkout. A confirmation
    /// freezes its snapshot until the worker has rechecked it or the user cancels.
    pub fn update(&mut self, app: &mut App, visible: bool) -> bool {
        let mut dirty = false;
        let dir = folder(app, self.open);
        if self.cwd != dir {
            self.cancel_generation();
            self.save_draft();
            self.cwd = dir;
            self.repo = None;
            self.detailed = false;
            self.view = View::default();
            self.refresh();
            dirty = true;
        }
        if let Some(job) = &self.job {
            let result = match job.rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return dirty,
                Err(_) => Err(anyhow::anyhow!("Git stopped unexpectedly.")),
                Ok(done) => done,
            };
            let job = self.job.take().unwrap();
            dirty = true;
            if Some(&job.cwd) != self.cwd.as_ref() || (job.task.is_write() && !self.open) {
                if job.task.is_write() {
                    let (kind, message) = match result {
                        Ok(Answer::Wrote(_, Notice::Skipped { summary, .. })) => (Kind::Info, summary),
                        Ok(_) => (Kind::Info, format!("{} complete", job.task.label())),
                        Err(e) => (Kind::Error, format!("{e:#}")),
                    };
                    app.toast(kind, format!("{} · {message}", job.cwd.display()));
                    self.refresh();
                }
            } else {
                match result {
                    Ok(Answer::Scan(repo, detailed)) => {
                        let live = matches!(self.view.selected, Some(Source::File(_) | Source::Compare(_)));
                        self.accept(*repo, detailed);
                        if live && self.open && self.view.confirm.is_none() {
                            self.load_review();
                        }
                    }
                    Ok(Answer::Review(source, ignore, review)) => {
                        if self.view.selected.as_ref() == Some(&source) && self.view.ignore_spaces == ignore {
                            self.view.review = Some(review);
                            self.view.review_error = None;
                        }
                    }
                    Ok(Answer::Pulls(pulls)) => self.view.pulls = Some(pulls),
                    Ok(Answer::Draft(op)) => self.ask(op),
                    Ok(Answer::Wrote(op, message)) => {
                        if let Op::Worktree { path, .. } = &op {
                            self.focused = false;
                            app.add_project(path.clone());
                        }
                        if !matches!(op, Op::Stage(_) | Op::Unstage(_) | Op::Fetch) {
                            if matches!(op, Op::Commit { .. }) {
                                self.view.inputs[0].set_text("");
                            }
                            self.go(Page::Changes);
                        }
                        self.view.pulls = None;
                        self.view.message = Some(message);
                        self.refresh();
                    }
                    Err(error) => {
                        let text = format!("{error:#}");
                        if let Task::Review(source, ignore) = &job.task {
                            if self.view.selected.as_ref() == Some(source) && self.view.ignore_spaces == *ignore {
                                self.view.review = None;
                                self.view.review_error = Some(text);
                            }
                        } else {
                            if matches!(job.task, Task::Scan) {
                                self.repo = None;
                                self.next = Instant::now() + Duration::from_secs(10);
                            }
                            if matches!(job.task, Task::Generate(_)) {
                                self.view.field = Some(0);
                                self.refresh();
                            } else if job.task.is_write() {
                                self.refresh();
                            }
                            self.view.message = Some(Notice::Error(text));
                        }
                    }
                }
            }
        }
        if self.job.is_none() && self.cwd.is_some() && self.view.confirm.is_none() && visible {
            if Instant::now() >= self.next {
                self.scan();
            } else if self.open && self.view.review.is_none() && self.view.review_error.is_none() {
                self.load_review();
            }
        }
        dirty
    }

    pub fn wake_in(&self) -> Option<Duration> {
        (self.cwd.is_some() && self.job.is_none() && self.view.confirm.is_none())
            .then(|| self.next.saturating_duration_since(Instant::now()))
    }

    fn go(&mut self, page: Page) {
        self.save_draft();
        let Some(repo) = self.repo.clone() else {
            self.view.page = page;
            return;
        };
        self.view.page = page;
        self.view.confirm = None;
        self.view.list_scroll = 0.0;
        self.view.full_diff = false;
        self.view.field = None;
        self.view.message = None;
        self.view.inputs = Default::default();
        for input in &mut self.view.inputs {
            input.selectable = true;
        }
        let source = match page {
            Page::Changes | Page::Commit => repo.files.first().cloned().map(Source::File),
            Page::History => repo.history.first().map(|c| Source::Commit(c.id.clone())),
            Page::Stashes => repo.stashes.first().map(|(id, _)| Source::Stash(id.clone())),
            Page::Compare => repo
                .branches
                .iter()
                .find(|b| b.name == format!("{}/{}", repo.remote, repo.base))
                .or_else(|| repo.branches.iter().find(|b| b.name == repo.base))
                .map(|b| Source::Compare(b.reference.clone())),
            _ => None,
        };
        self.select(source);
        if self.field_count() > 0 {
            self.view.field = Some(0);
        }
        let v = &mut self.view;
        match page {
            Page::Commit => {
                if let Some(message) = self.drafts.get(&(repo.root.clone(), repo.branch.clone())) {
                    v.inputs[0].set_text(message);
                }
            }
            Page::PullRequest => {
                v.inputs[0].set_text(repo.history.first().map_or("", |c| c.subject.as_str()));
                v.inputs[1].set_text(&repo.base);
            }
            Page::Publish => v.inputs[0].set_text(&repo.root.file_name().unwrap_or_default().to_string_lossy()),
            Page::Pulls => self.load_pulls(),
            _ => {}
        }
    }

    fn field_count(&self) -> usize {
        match self.view.page {
            Page::Commit | Page::Worktree => 2,
            Page::PullRequest => 3,
            Page::Remote | Page::Publish | Page::Stash | Page::Compare | Page::Branches | Page::History => 1,
            _ => 0,
        }
    }

    fn worktree_path(&self, repo: &Repo) -> PathBuf {
        let [name, dest, _] = &self.view.inputs;
        if !dest.is_blank() {
            return PathBuf::from(dest.text().trim());
        }
        let root = repo.root.file_name().unwrap_or_default().to_string_lossy();
        repo.root
            .with_file_name(format!("{root}-{}", name.text().trim().replace(['/', '\\'], "-")))
    }

    fn form(&self, repo: &Repo) -> Option<Op> {
        let [a, b, c] = self.view.inputs.each_ref().map(|i| i.text().trim().to_string());
        Some(match self.view.page {
            Page::Commit => Op::Commit {
                message: a,
                branch: b,
                push: self.view.after != After::Local,
                pr: self.view.after == After::PullRequest,
            },
            Page::Branches => Op::Create(a),
            Page::Worktree => Op::Worktree {
                name: a,
                base: self.view.base.clone(),
                path: self.worktree_path(repo),
            },
            Page::Remote => Op::Remote(a),
            Page::Publish => Op::Publish(a),
            Page::PullRequest => Op::Pr {
                title: a,
                base: b,
                body: c,
            },
            Page::Stash => Op::Stash(if a.is_empty() {
                format!("Changes on {}", repo.branch_label())
            } else {
                a
            }),
            _ => return None,
        })
    }

    fn submit(&mut self, app: &App) {
        let Some(repo) = self.repo.clone().filter(|r| self.view.can_submit(r)) else {
            if self.view.page == Page::Branches {
                self.view.field = Some(0);
                self.view.message = Some(Notice::Error("Enter a name for the new branch.".into()));
            }
            return;
        };
        let Some(op) = self.form(&repo) else { return };
        if !matches!(&op, Op::Commit { message, .. } if message.is_empty()) {
            self.ask(op);
            return;
        }
        let preferred = match app
            .focused()
            .and_then(|id| app.panes.get(&id))
            .and_then(|p| p.as_term_ref())
            .and_then(|p| p.meta.harness)
        {
            Some(bro_core::Harness::Claude) => bro_proxy::LoginFamily::Claude,
            _ => bro_proxy::LoginFamily::Codex,
        };
        let svc = app.svc.clone();
        self.view.message = None;
        self.view.field = None;
        self.view.targets.clear();
        let cancel = Arc::new(AtomicBool::new(false));
        self.start(Task::Generate(cancel.clone()), move || {
            message::draft(&svc, preferred, &repo, op, &cancel).map(Answer::Draft)
        });
    }

    fn run(&mut self, op: Op) {
        let Some(repo) = self.repo.clone() else { return };
        if self.busy() {
            return;
        }
        self.view.message = None;
        self.view.field = None;
        self.view.confirm = None;
        self.view.targets.clear();
        self.start(Task::Write(op.label()), move || {
            let result = repo::execute(&repo, &op)?;
            Ok(Answer::Wrote(op, result))
        });
    }

    fn ask(&mut self, op: Op) {
        if matches!(op, Op::Stage(_) | Op::Unstage(_)) {
            self.run(op);
        } else {
            self.job = None;
            self.view.message = None;
            self.view.list_scroll = 0.;
            self.view.confirm = Some(op);
            self.view.field = None;
        }
    }

    fn back(&mut self) {
        if self.generating() {
            self.cancel_generation();
            return;
        }
        if self.view.confirm.take().is_some() {
            self.view.list_scroll = 0.;
            return;
        }
        if self.view.full_diff {
            self.view.full_diff = false;
            return;
        }
        if self.view.page != Page::Changes {
            self.go(Page::Changes);
        } else {
            self.close();
        }
    }

    fn hit(&mut self, target: Target, point: Point, app: &mut App) {
        self.focused = true;
        if self.generating() && matches!(target, Target::Cancel) {
            self.cancel_generation();
            return;
        }
        if self.busy() && !matches!(target, Target::Close | Target::Expand) {
            return;
        }
        if self.view.confirm.is_some()
            && !matches!(
                target,
                Target::Confirm | Target::EditMessage | Target::Cancel | Target::Close | Target::Expand
            )
        {
            return;
        }
        let repo = self.repo.clone();
        match target {
            Target::Close => self.close(),
            Target::Refresh if self.view.page == Page::Pulls => {
                self.select(None);
                self.view.message = None;
                self.load_pulls();
            }
            Target::Refresh => {
                self.view.message = None;
                self.refresh();
            }
            Target::Expand => self.view.wide = !self.view.wide,
            Target::Page(page) => self.go(page),
            Target::Select(source) => self.select(Some(source)),
            Target::Commit(after) => {
                self.view.after = after;
                self.go(Page::Commit);
            }
            Target::Run(op) => self.ask(op),
            Target::Submit => self.submit(app),
            Target::EditMessage => {
                if let Some(Op::Commit { message, .. }) = self.view.confirm.take() {
                    self.view.list_scroll = 0.;
                    self.view.inputs[0].set_text(&message);
                    self.view.inputs[0].select(0, 0);
                    self.view.field = Some(0);
                }
            }
            Target::Confirm => {
                if let Some(op) = self.view.confirm.take() {
                    self.run(op);
                }
            }
            Target::Cancel => self.back(),
            Target::Discard => {
                if let (Some(Source::File(f)), Some(diff)) = (&self.view.selected, &self.view.review) {
                    self.ask(Op::Restore(f.clone(), diff.raw.clone()));
                }
            }
            Target::Field(i) => {
                self.view.field = Some(i);
                if let Some(line) = self
                    .view
                    .field_hits
                    .iter()
                    .filter(|l| l.field == i)
                    .min_by(|a, b| (point.y - a.origin.y).abs().total_cmp(&(point.y - b.origin.y).abs()))
                {
                    let at = line.start + line.text.layout.index_at((point.x - line.origin.x) * line.scale);
                    self.view.inputs[i].select(at, at);
                }
            }
            Target::StartWorktree(base) => {
                self.view.base = base;
                self.go(Page::Worktree);
            }
            Target::OpenWorktree(path) => {
                self.focused = false;
                app.add_project(path);
            }
            Target::OpenFile => {
                if let (Some(repo), Some(Source::File(f))) = (repo, &self.view.selected) {
                    self.focused = false;
                    app.preview_file(repo.root.join(&f.path));
                }
            }
            Target::Copy => {
                if let Some(review) = &self.view.review {
                    window::set_clipboard(&review.raw);
                }
            }
            Target::Split => self.view.split = !self.view.split,
            Target::Spaces => {
                self.view.ignore_spaces = !self.view.ignore_spaces;
                self.view.review = None;
                self.view.review_error = None;
            }
            Target::Maximize => self.view.full_diff = !self.view.full_diff,
            Target::PullUrl(url) if url.starts_with("https://github.com/") => {
                let _ = app.tx.send(crate::pane::Event::OpenLink(url));
            }
            Target::PullUrl(_) => {}
            Target::Dismiss => self.view.message = None,
            Target::CopyMessage => {
                if let Some(message) = &self.view.message {
                    window::set_clipboard(&message.full_text());
                }
            }
        }
    }

    pub fn scroll(&mut self, p: Point, dy: f32, horizontal: bool) {
        let v = &mut self.view;
        if v.diff.contains(p) {
            if horizontal {
                v.horizontal = (v.horizontal - dy).clamp(0., 65000.);
            } else {
                v.diff_scroll = (v.diff_scroll - dy).clamp(0., v.diff_end);
            }
        } else {
            v.list_scroll = (v.list_scroll - dy).clamp(0., v.list_end);
        }
    }

    fn paste(&mut self, text: &str) {
        if let Some(i) = self.view.field {
            let multiline = i == 0 && self.view.page == Page::Commit;
            let input = &mut self.view.inputs[i];
            let text: String = text
                .replace("\r\n", "\n")
                .chars()
                .take(4096usize.saturating_sub(input.text().len()))
                .map(|c| {
                    if c.is_control() && !(multiline && c == '\n') {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            input.insert(&text);
            self.view.list_scroll = 0.;
        }
    }

    fn key(&mut self, mut k: KeyEvent, app: &App) {
        let ctrl = k.modifiers.contains(Mods::CONTROL);
        if k.code == KeyCode::Esc {
            self.back();
            return;
        }
        if self.busy() || self.view.confirm.is_some() {
            return;
        }
        if matches!(k.code, KeyCode::Tab | KeyCode::BackTab) && self.field_count() > 0 {
            let n = self.field_count();
            self.view.field =
                Some((self.view.field.unwrap_or(n - 1) + if k.code == KeyCode::Tab { 1 } else { n - 1 }) % n);
            return;
        }
        let message = self.view.page == Page::Commit && self.view.field == Some(0);
        if k.code == KeyCode::Enter && !(message && k.modifiers.contains(Mods::SHIFT)) {
            self.submit(app);
            return;
        }
        if matches!(k.code, KeyCode::PageDown | KeyCode::PageUp) {
            let down = k.code == KeyCode::PageDown;
            let v = &mut self.view;
            v.diff_scroll = (v.diff_scroll + if down { v.diff.h } else { -v.diff.h }).clamp(0., v.diff_end);
            return;
        }
        if let Some(i) = self.view.field {
            if ctrl && let KeyCode::Char(c) = k.code {
                k.code = KeyCode::Char(c.to_ascii_lowercase());
            }
            let input = &mut self.view.inputs[i];
            match k.code {
                KeyCode::Char('a') if ctrl => input.select_all(),
                KeyCode::Char('c' | 'x') if ctrl => {
                    if let Some(text) = input.selected() {
                        window::set_clipboard(text);
                    }
                    if k.code == KeyCode::Char('x') {
                        input.delete_selection();
                    }
                }
                KeyCode::Char('v') if ctrl => {
                    if let Some(text) = window::clipboard_text() {
                        self.paste(&text);
                    }
                }
                KeyCode::Char(_) if input.text().len() >= 4096 && !ctrl => {}
                _ => {
                    input.key(k, if message { self.view.message_cols.max(4) } else { 4096 });
                }
            }
            self.view.list_scroll = 0.;
        } else {
            let v = &mut self.view;
            match k.code {
                KeyCode::Up => v.diff_scroll = (v.diff_scroll - 20.).max(0.),
                KeyCode::Down => v.diff_scroll = (v.diff_scroll + 20.).min(v.diff_end),
                KeyCode::Left => v.horizontal = (v.horizontal - 40.).max(0.),
                KeyCode::Right => v.horizontal += 40.,
                KeyCode::Char('r' | 'R') => self.refresh(),
                _ => {}
            }
        }
    }
}

pub(super) fn toggle(g: &mut Gui, pane: Option<PaneId>, entry: GitEntry) {
    if let Some(id) = pane {
        g.app.focus_pane(id);
        g.app.leave_sidebar();
    }
    if g.git.open && entry == GitEntry::Panel {
        g.git.close();
    } else {
        super::find::blur(g);
        g.media.focus = false;
        g.media.expanded = false;
        g.media.close_menu();
        g.git.show();
        g.git.update(&mut g.app, true);
        if !g.git.busy() {
            match entry {
                GitEntry::Panel => {}
                GitEntry::Branches => g.git.go(Page::Branches),
                GitEntry::Actions => g.git.go(Page::Actions),
                GitEntry::Commit => {
                    g.git.view.after = After::Local;
                    g.git.go(Page::Commit);
                }
            }
        }
    }
    g.dirty = true;
}

pub(super) fn click(g: &mut Gui, n: usize, point: Point) {
    if let Some(target) = g.git.view.targets.get(n).cloned() {
        g.git.hit(target, point, &mut g.app);
    } else {
        g.git.focused = true;
    }
    g.dirty = true;
}

pub(super) fn active(g: &Gui) -> bool {
    g.git.open
        && g.git.focused
        && !g.app.overlay.is_open()
        && g.app.theme_editor.is_none()
        && !g.media.expanded
        && g.context_menu.is_none()
        && !g.app.prefix_armed
}

pub(super) fn key(g: &mut Gui, k: KeyEvent) -> bool {
    if !active(g) {
        return false;
    }
    if g.app.keymap.is_prefix(&k) || k.modifiers.contains(Mods::ALT) && g.app.keymap.direct(&k).is_some() {
        g.git.focused = false;
        return false;
    }
    g.app.touched();
    if g.app.keymap.direct(&k) == Some(crate::keymap::Act::Git) {
        g.git.close();
    } else {
        g.git.key(k, &g.app);
    }
    g.dirty = true;
    true
}

pub(super) fn paste(g: &mut Gui, text: &str) -> bool {
    if !active(g) {
        return false;
    }
    g.git.paste(text);
    true
}
