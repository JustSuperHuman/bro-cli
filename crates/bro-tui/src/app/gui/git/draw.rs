use super::super::{
    actions::Action,
    kit::{
        Cursor, Style, Ui, size, weight,
        widgets::{self, Kind as Button},
    },
};
use super::*;
use bro_gfx::{Color, text::Align};

const BRANCH: &str = "\u{F062C}";
const CLOSE: &str = "\u{F0156}";
const REFRESH: &str = "\u{F0450}";
const EXPAND: &str = "\u{F0293}";
const FOLD: &str = "\u{F0294}";
const LINE: f32 = 20.;

fn label(ui: &mut Ui, r: Rect, text: &str, ink: Color) {
    ui.label_in(r, text, Style::new(size::BODY, weight::MEDIUM, ink), Align::Left);
}

fn caption(ui: &mut Ui, r: Rect, text: &str, ink: Color) {
    ui.label_in(r, text, Style::new(size::SMALL, weight::MEDIUM, ink), Align::Left);
}

fn pad(r: Rect, n: f32) -> Rect {
    Rect::new(r.x + n, r.y, (r.w - n * 2.).max(0.), r.h)
}

fn visible(r: Rect, viewport: Rect) -> bool {
    r.bottom() > viewport.y && r.y < viewport.bottom()
}

fn hint(ui: &mut Ui, r: Rect, text: &str) {
    if ui.hovered(r) {
        widgets::tooltip_wrapped(ui, r, text, 380.);
    }
}

fn counts(ui: &mut Ui, r: Rect, added: usize, removed: usize) -> f32 {
    let mut x = r.right();
    for (s, color) in [(format!("−{removed}"), ui.t.danger), (format!("+{added}"), ui.t.good)] {
        let style = Style::mono(size::SMALL, color);
        let w = ui.measure(&s, style);
        x -= w + 6.;
        ui.label_in(Rect::new(x, r.y, w + 2., r.h), &s, style, Align::Left);
    }
    x - 4.
}

impl Panel {
    pub fn draw(&mut self, ui: &mut Ui, r: Rect, focused: bool, floating: bool) {
        self.bounds = r;
        self.floating = floating;
        let t = ui.t;
        let busy = self.busy();
        let generating = self.generating();
        let v = &mut self.view;
        v.targets.clear();
        v.field_hits.clear();
        v.caret = None;
        v.diff = Rect::ZERO;
        v.list = Rect::ZERO;
        ui.layer();
        ui.clip(r, 0.);
        ui.fill(r, t.surface);
        ui.hit_with(r, Action::Git(usize::MAX), Cursor::Default);
        let (bar, mut area) = r.split_top(44.);
        ui.fill(bar, t.raised);
        ui.hline(bar.x, bar.bottom() - ui.hair(), bar.w, t.hairline);
        let mut left = pad(bar, 9.);
        for (glyph, tip, action) in [
            (CLOSE, "Close Git", Target::Close),
            (
                if v.wide { FOLD } else { EXPAND },
                if v.wide { "Dock Git" } else { "Expand Git" },
                Target::Expand,
            ),
            (REFRESH, "Refresh Git status", Target::Refresh),
        ] {
            let (rest, slot) = left.split_right(30.);
            v.icon(ui, slot.centered(28., 28.), glyph, tip, false, action);
            left = rest;
        }
        if let Some(repo) = self.repo.as_deref().filter(|r| r.initialized) {
            let name = repo.root.file_name().unwrap_or_default().to_string_lossy();
            let (icon, text) = left.split_left(28.);
            let button = left.centered(left.w, 30.);
            if ui.hovered(button) {
                ui.round(button, 6., t.hover);
            }
            ui.icon(icon, BRANCH, 16., t.accent);
            let (text, chevron) = text.split_right(24.);
            let title = if text.w > 220. {
                format!("{name}   /   {}", repo.branch_label())
            } else {
                repo.branch_label()
            };
            label(ui, text, &title, t.text);
            ui.icon(chevron, "\u{F0140}", 15., t.muted);
            ui.hit(button, v.act(Target::Page(Page::Branches)));
            hint(
                ui,
                button,
                &format!("{} · {}", repo.root.display(), repo.branch_label()),
            );
        } else {
            ui.icon(left.split_left(28.).0, BRANCH, 16., t.accent);
            label(ui, left.split_left(28.).1, "Git", t.text);
        }
        if let Some(job) = &self.job
            && (busy || job.started.elapsed().as_millis() > 350)
        {
            let (status, rest) = area.split_top(34.);
            area = rest;
            ui.spinner(Point::new(status.x + 20., status.y + 17.), 5., 1.6, t.accent);
            ui.ticking = true;
            caption(
                ui,
                status.split_left(36.).1,
                &format!("{}…   {}s", job.task.label(), job.started.elapsed().as_secs()),
                t.accent,
            );
        }
        if let Some(notice) = v.message.as_ref() {
            let (color, message) = match notice {
                Notice::Success(text) => (t.good, text.as_str()),
                Notice::Skipped { summary, .. } => (t.warn, summary.as_str()),
                Notice::Error(text) => (t.danger, repo::error_preview(text)),
            };
            // Only lay out the explanation. The copy button retains all diagnostics.
            let text = ui.para(
                message,
                Style::new(size::SMALL, weight::MEDIUM, color),
                (area.w - 84.).max(20.),
                Some(3),
            );
            let (notice, rest) = area.split_top((text.h + 16.).max(38.));
            area = rest;
            ui.fill(notice, color.with_alpha(0.08));
            ui.draw(&text, Point::new(notice.x + 14., notice.y + 8.));
            let (_, buttons) = notice.split_right(64.);
            let (copy, close) = buttons.split_left(30.);
            v.icon(
                ui,
                copy.centered(26., 26.),
                "\u{F018F}",
                "Copy full message",
                false,
                Target::CopyMessage,
            );
            v.icon(ui, close.centered(26., 26.), CLOSE, "Dismiss", false, Target::Dismiss);
        }
        let editing = focused && self.focused && !busy;
        if let Some(repo) = self.repo.as_deref() {
            if v.confirm.is_some() {
                v.confirmation(ui, area, repo);
            } else if !repo.initialized {
                let inner = pad(area, 20.);
                label(
                    ui,
                    Rect::new(inner.x, inner.y + 20., inner.w, 28.),
                    "This folder has no Git repository.",
                    t.text,
                );
                caption(
                    ui,
                    Rect::new(inner.x, inner.y + 52., inner.w, 26.),
                    &repo.root.display().to_string(),
                    t.muted,
                );
                widgets::button(
                    ui,
                    Rect::new(inner.x, inner.y + 92., 140., 34.),
                    "Initialize Git",
                    Button::Primary,
                    v.act(Target::Run(Op::Init)),
                );
            } else if self.detailed {
                v.content(ui, area, editing, repo, generating);
            }
        } else if self.cwd.is_none() {
            label(
                ui,
                pad(area.split_top(70.).0, 16.),
                "Choose a local project or session to see Git changes.",
                t.muted,
            );
        }
        ui.unclip();
        ui.vline(r.x, r.y, r.h, t.hairline);
        if !floating {
            let edge = Rect::new(r.x - 3., r.y, 6., r.h);
            if ui.hovered(edge) {
                ui.vline(r.x, r.y, r.h, t.accent);
            }
            ui.hit_with(edge, Action::GitResize, Cursor::ResizeH);
        }
    }
}

impl View {
    fn act(&mut self, target: Target) -> Action {
        let index = self.targets.len();
        self.targets.push(target);
        Action::Git(index)
    }

    fn icon(&mut self, ui: &mut Ui, r: Rect, glyph: &str, title: &str, active: bool, target: Target) {
        if active {
            ui.round(r, 5., ui.t.selected);
        }
        if widgets::icon_button(
            ui,
            r,
            glyph,
            if active { ui.t.accent } else { ui.t.muted },
            self.act(target),
        ) {
            widgets::tooltip(ui, r, title);
        }
    }

    fn link(&mut self, ui: &mut Ui, r: Rect, name: &str, target: Target) {
        if ui.hovered(r) {
            ui.round(r, 5., ui.t.hover);
        }
        ui.label_in(
            r,
            name,
            Style::new(size::SMALL, weight::SEMIBOLD, ui.t.accent),
            Align::Center,
        );
        ui.hit(r, self.act(target));
    }

    fn open_pr(&self, repo: &Repo) -> Option<&PullRequest> {
        self.pulls
            .as_ref()?
            .iter()
            .find(|p| !p.is_cross_repository && p.head_ref_name == repo.destination)
    }

    fn quick(&self, repo: &Repo) -> (&'static str, Target) {
        let pr = repo.can_pr() && !repo.is_default() && self.open_pr(repo).is_none();
        if repo.conflicts() {
            return ("Resolve conflicts", Target::Page(Page::Changes));
        }
        if !repo.files.is_empty() {
            let after = if !repo.can_push() {
                After::Local
            } else if pr {
                After::PullRequest
            } else {
                After::Push
            };
            return (after.label(), Target::Commit(after));
        }
        if repo.detached() || repo.head.is_empty() {
            return ("Branches", Target::Page(Page::Branches));
        }
        if repo.remote.is_empty() {
            return ("Publish repository", Target::Page(Page::Publish));
        }
        if repo.behind > 0 {
            if repo.ahead > 0 {
                return ("Compare", Target::Page(Page::Compare));
            }
            return ("Pull", Target::Run(Op::Pull));
        }
        if repo.ahead > 0 || repo.upstream.is_empty() {
            let op = Op::Push { pr };
            return (op.label(), Target::Run(op));
        }
        if let Some(open) = self.open_pr(repo) {
            return ("Open PR", Target::PullUrl(open.url.clone()));
        }
        if pr {
            return ("Create PR", Target::Page(Page::PullRequest));
        }
        ("Fetch", Target::Run(Op::Fetch))
    }

    fn content(&mut self, ui: &mut Ui, r: Rect, focused: bool, repo: &Repo, generating: bool) {
        let t = ui.t;
        let (bar, rest) = r.split_top(48.);
        let (title, menu) = pad(bar, 12.).split_right(30.);
        let (name, target) = self.quick(repo);
        let w = (widgets::button_width(ui, name) + 2.).min(title.w * 0.7);
        let (state, primary) = title.split_right(w);
        let state_text = if repo.detached() {
            "Detached HEAD".into()
        } else if repo.head.is_empty() {
            "No commits yet".into()
        } else if repo.upstream.is_empty() {
            "No upstream".into()
        } else if repo.ahead + repo.behind == 0 {
            format!("{} · Up to date", repo.upstream)
        } else {
            format!("↑ {}   ↓ {}   {}", repo.ahead, repo.behind, repo.upstream)
        };
        caption(
            ui,
            state.split_right(6.).0,
            &state_text,
            if repo.behind > 0 { t.warn } else { t.muted },
        );
        hint(ui, state, &state_text);
        let primary = primary.centered(w, 30.);
        let menu = menu.centered(30., 30.);
        let both = Rect::new(primary.x, primary.y, primary.w + menu.w, primary.h);
        widgets::control(ui, both, t.control);
        for rect in [primary, menu] {
            if ui.hovered(rect) {
                ui.round(rect, 5., t.control_hover);
            }
        }
        ui.vline(menu.x, menu.y + 5., 20., t.stroke);
        ui.label_in(
            primary,
            name,
            Style::new(size::BODY, weight::SEMIBOLD, t.text),
            Align::Center,
        );
        ui.hit(primary, self.act(target));
        ui.icon(menu, "\u{F0140}", 16., t.muted);
        let page = if self.page == Page::Actions {
            Page::Changes
        } else {
            Page::Actions
        };
        ui.hit(menu, self.act(Target::Page(page)));
        hint(ui, menu, "Git actions");
        let (tabs, rest) = rest.split_top(36.);
        let tabs = pad(tabs, 10.);
        let items = [
            ("Changes", Page::Changes),
            ("History", Page::History),
            ("Compare", Page::Compare),
            ("Branches", Page::Branches),
            (
                if repo.github.is_some() { "PRs" } else { "More" },
                if repo.github.is_some() {
                    Page::Pulls
                } else {
                    Page::Actions
                },
            ),
        ];
        for (i, (name, page)) in items.iter().enumerate() {
            let w = tabs.w / items.len() as f32;
            let b = Rect::new(tabs.x + i as f32 * w, tabs.y, w, tabs.h);
            let selected = self.page == *page || (*page == Page::Changes && self.page == Page::Commit);
            if ui.hovered(b) {
                ui.round(b.inset(2.), 6., t.hover);
            }
            ui.label_in(
                b,
                name,
                Style::new(size::SMALL, weight::SEMIBOLD, if selected { t.text } else { t.muted }),
                Align::Center,
            );
            if selected {
                ui.round(
                    Rect::new(b.x + 8., b.bottom() - 2., (w - 16.).max(0.), 2.),
                    1.,
                    t.accent,
                );
            }
            ui.hit(b, self.act(Target::Page(*page)));
        }
        ui.hline(r.x, tabs.bottom(), r.w, t.hairline);
        let area = rest.split_top(4.).1;
        match self.page {
            Page::Actions => self.actions(ui, area, repo),
            Page::Branches => self.items(ui, area, focused, repo),
            Page::Worktree | Page::Remote | Page::Publish | Page::PullRequest | Page::Stash => {
                self.form_fields(ui, area, focused, repo, false)
            }
            _ => {
                let area = if self.page == Page::Commit {
                    let (rest, form) = area.split_bottom(self.commit_height() + 18.);
                    self.form_fields(ui, form, focused, repo, generating);
                    rest
                } else {
                    area
                };
                if area.h < 122. && self.page == Page::Commit {
                    self.items(ui, area, focused, repo);
                } else if self.full_diff {
                    self.preview(ui, area);
                } else if self.selected.is_none() {
                    self.items(ui, area, focused, repo);
                } else {
                    let (list, preview) = if area.w > 860. {
                        let (list, diff) = area.split_left((area.w * 0.34).min(410.));
                        ui.vline(diff.x, diff.y, diff.h, t.hairline);
                        (list, diff)
                    } else {
                        let rows = if self.page == Page::Changes || self.page == Page::Commit {
                            (repo.files.len() + 2) as f32 * 30.
                        } else {
                            290.
                        };
                        area.split_top(rows.min((area.h * 0.41).max(86.)))
                    };
                    self.items(ui, list, focused, repo);
                    self.preview(ui, preview);
                }
            }
        }
    }

    fn actions(&mut self, ui: &mut Ui, r: Rect, repo: &Repo) {
        let is_behind = repo.behind > 0;
        let can_push = repo.can_push() && !repo.head.is_empty() && (repo.ahead > 0 || repo.upstream.is_empty());
        let mut items = vec![
            (
                "Commit",
                "Choose files and write a message",
                !repo.files.is_empty(),
                Target::Commit(After::Local),
            ),
            (
                "Commit & push",
                "Commit staged files, then push",
                !repo.files.is_empty() && repo.can_push(),
                Target::Commit(After::Push),
            ),
        ];
        if repo.github.is_some() && self.open_pr(repo).is_none() {
            items.push((
                "Commit, push & PR",
                "Open a pull request on GitHub",
                !repo.files.is_empty() && repo.can_push(),
                Target::Commit(After::PullRequest),
            ));
        }
        if repo.remote.is_empty() {
            items.push((
                "Add remote",
                "Connect an existing repository",
                true,
                Target::Page(Page::Remote),
            ));
            items.push((
                "Publish repository",
                "Create a private GitHub repository",
                !repo.head.is_empty() && !repo.detached(),
                Target::Page(Page::Publish),
            ));
        } else {
            items.extend([
                ("Fetch", "Update remote branches", true, Target::Run(Op::Fetch)),
                (
                    "Pull",
                    "Fast-forward from upstream",
                    !repo.upstream.is_empty() && !(is_behind && repo.ahead > 0),
                    Target::Run(Op::Pull),
                ),
                (
                    "Push",
                    if is_behind {
                        "Pull upstream changes first"
                    } else {
                        "Send local commits"
                    },
                    can_push,
                    Target::Run(Op::Push { pr: false }),
                ),
            ]);
            if repo.github.is_some() {
                items.push((
                    "Create PR",
                    "Choose a title and base branch",
                    repo.can_pr() && !repo.upstream.is_empty() && self.open_pr(repo).is_none(),
                    Target::Page(Page::PullRequest),
                ));
                items.push((
                    "Pull requests",
                    "Browse open PRs with GitHub CLI",
                    true,
                    Target::Page(Page::Pulls),
                ));
            }
        }
        items.extend([
            (
                "Branches",
                "Switch or create a branch",
                true,
                Target::Page(Page::Branches),
            ),
            (
                "New worktree",
                "Start from HEAD in a new folder",
                !repo.head.is_empty(),
                Target::StartWorktree("HEAD".into()),
            ),
            (
                "Stash changes",
                "Include untracked files",
                !repo.head.is_empty() && !repo.files.is_empty() && !repo.conflicts(),
                Target::Page(Page::Stash),
            ),
            (
                "Stashes",
                "Review or apply saved changes",
                !repo.stashes.is_empty(),
                Target::Page(Page::Stashes),
            ),
        ]);
        self.begin(ui, r, items.len() as f32 * 40.);
        for (i, (title, detail, enabled, target)) in items.into_iter().enumerate() {
            let b = self.row(i, 40.);
            if !visible(b, r) {
                continue;
            }
            if enabled {
                widgets::row(ui, b, ("git-action", title), false, self.act(target));
            }
            let (name, info) = pad(b, 10.).split_left(144.);
            label(ui, name, title, if enabled { ui.t.text } else { ui.t.faint });
            caption(ui, info, detail, if enabled { ui.t.muted } else { ui.t.faint });
        }
        self.end(ui);
    }

    fn begin(&mut self, ui: &mut Ui, list: Rect, height: f32) {
        self.list = list;
        self.list_end = (height - list.h).max(0.);
        self.list_scroll = self.list_scroll.min(self.list_end);
        ui.clip(list, 0.);
    }

    fn row(&self, index: usize, h: f32) -> Rect {
        pad(
            Rect::new(
                self.list.x,
                self.list.y - self.list_scroll + index as f32 * h,
                self.list.w,
                h,
            ),
            7.,
        )
    }

    fn end(&self, ui: &mut Ui) {
        let r = self.list;
        widgets::scrollbar(ui, r, self.list_end + r.h, r.h, self.list_scroll, 0.85);
        ui.unclip();
    }

    fn items(&mut self, ui: &mut Ui, mut area: Rect, focused: bool, repo: &Repo) {
        let t = ui.t;
        if matches!(self.page, Page::Compare | Page::Branches | Page::History) {
            let (bar, rest) = area.split_top(44.);
            area = rest;
            let mut field = pad(bar, 12.);
            if self.page == Page::Branches {
                let (rest, new) = field.split_right(90.);
                field = rest.split_right(8.).0;
                self.link(ui, new.centered(90., 30.), "New branch", Target::Submit);
            }
            let place = match self.page {
                Page::History => "Search recent commits",
                Page::Branches => "Search or name a new branch",
                _ => "Compare HEAD with a branch",
            };
            self.field(ui, field.centered(field.w, 32.), 0, place, focused);
        }
        let query = self.inputs[0].text().to_lowercase();
        match self.page {
            Page::Changes | Page::Commit => self.files(ui, area, repo),
            Page::History => {
                let commits: Vec<_> = repo
                    .history
                    .iter()
                    .filter(|c| {
                        query.is_empty()
                            || c.id.contains(&query)
                            || c.subject.to_lowercase().contains(&query)
                            || c.author.to_lowercase().contains(&query)
                    })
                    .collect();
                self.begin(ui, area, commits.len() as f32 * 49.);
                if commits.is_empty() {
                    caption(ui, pad(area.split_top(42.).0, 14.), "No matching commits.", t.muted);
                }
                for (i, c) in commits.into_iter().enumerate() {
                    let b = self.row(i, 49.);
                    if !visible(b, area) {
                        continue;
                    }
                    let s = Source::Commit(c.id.clone());
                    let selected = self.selected.as_ref() == Some(&s);
                    widgets::row(ui, b, ("git-log", &c.id), selected, self.act(Target::Select(s)));
                    let (top, bottom) = pad(b, 9.).split_top(25.);
                    label(ui, top, &c.subject, t.text);
                    caption(
                        ui,
                        bottom,
                        &format!("{}   ·   {}   ·   {}", &c.id[..8], c.author, c.date),
                        t.muted,
                    );
                    hint(ui, b, &c.subject);
                }
                self.end(ui);
            }
            Page::Branches | Page::Compare => {
                let branches: Vec<_> = repo
                    .branches
                    .iter()
                    .filter(|b| query.is_empty() || b.name.to_lowercase().contains(&query))
                    .collect();
                self.begin(ui, area, branches.len() as f32 * 48.);
                if branches.is_empty() {
                    caption(ui, pad(area.split_top(42.).0, 14.), "No matching branches.", t.muted);
                }
                for (i, branch) in branches.into_iter().enumerate() {
                    let b = self.row(i, 48.);
                    if visible(b, area) {
                        self.branch(ui, b, branch, repo);
                    }
                }
                self.end(ui);
            }
            Page::Pulls => {
                let n = self.pulls.as_ref().map_or(0, Vec::len);
                self.begin(ui, area, n as f32 * 52.);
                if self.pulls.is_some() && n == 0 {
                    caption(ui, pad(area.split_top(48.).0, 14.), "No open pull requests.", t.muted);
                }
                for i in 0..n {
                    let b = self.row(i, 52.);
                    if !visible(b, area) {
                        continue;
                    }
                    let pr = &self.pulls.as_ref().unwrap()[i];
                    let title = format!("#{}   {}", pr.number, pr.title);
                    let detail = format!(
                        "{}{} → {}",
                        if pr.is_draft { "Draft   ·   " } else { "" },
                        pr.head_ref_name,
                        pr.base_ref_name
                    );
                    let url = pr.url.clone();
                    let number = pr.number;
                    let Some(github) = repo.github.clone() else { continue };
                    let source = Source::Pull { github, number };
                    let selected = self.selected.as_ref() == Some(&source);
                    widgets::row(ui, b, ("git-pr", i), selected, self.act(Target::Select(source)));
                    let (info, actions) = pad(b, 8.).split_right(108.);
                    let (checkout, open) = actions.split_right(28.);
                    self.link(
                        ui,
                        checkout.centered(76., 28.),
                        "Check out",
                        Target::Run(Op::CheckoutPr(number)),
                    );
                    self.icon(
                        ui,
                        open.centered(26., 26.),
                        "\u{F03CC}",
                        "Open on GitHub",
                        false,
                        Target::PullUrl(url),
                    );
                    let (top, bottom) = info.split_top(26.);
                    label(ui, top, &title, t.text);
                    caption(ui, bottom, &detail, t.muted);
                    hint(ui, info, &title);
                }
                self.end(ui);
            }
            Page::Stashes => {
                self.begin(ui, area, repo.stashes.len() as f32 * 40.);
                for (i, (id, name)) in repo.stashes.iter().enumerate() {
                    let b = self.row(i, 40.);
                    if !visible(b, area) {
                        continue;
                    }
                    let source = Source::Stash(id.clone());
                    let selected = self.selected.as_ref() == Some(&source);
                    widgets::row(ui, b, ("git-stash", id), selected, self.act(Target::Select(source)));
                    let (title, apply) = pad(b, 8.).split_right(64.);
                    label(ui, title, name, t.text);
                    self.link(
                        ui,
                        apply.centered(60., 30.),
                        "Apply",
                        Target::Run(Op::Apply(id.clone())),
                    );
                }
                self.end(ui);
            }
            _ => {}
        }
    }

    fn branch(&mut self, ui: &mut Ui, b: Rect, branch: &Branch, repo: &Repo) {
        let t = ui.t;
        let current = !branch.remote && branch.name == repo.branch;
        let compare = self.page == Page::Compare;
        let selected = if compare {
            matches!(&self.selected, Some(Source::Compare(r)) if *r == branch.reference)
        } else {
            current
        };
        let action = if compare {
            Target::Select(Source::Compare(branch.reference.clone()))
        } else if current {
            Target::Page(Page::Changes)
        } else if let Some(path) = &branch.checkout {
            Target::OpenWorktree(path.clone())
        } else {
            Target::Run(Op::Switch(branch.clone()))
        };
        widgets::row(ui, b, ("git-branch", &branch.reference), selected, self.act(action));
        let (mark, mut title) = pad(b, 6.).split_left(25.);
        ui.icon(
            mark,
            if current { "\u{F012C}" } else { BRANCH },
            15.,
            if current { t.accent } else { t.muted },
        );
        if !compare {
            let (rest, wt) = title.split_right(76.);
            self.link(
                ui,
                wt.centered(75., 28.),
                "Worktree",
                Target::StartWorktree(branch.reference.clone()),
            );
            title = rest;
        }
        let (name, desc) = title.split_top(25.);
        label(ui, name, &branch.name, t.text);
        let info = if let Some(path) = &branch.checkout {
            format!(
                "{}   ·   {}",
                if current { "Current" } else { "Open worktree" },
                path.display()
            )
        } else {
            format!(
                "{}   ·   {}",
                if branch.remote { "Remote" } else { "Local" },
                branch.last
            )
        };
        caption(ui, desc, &info, t.muted);
        hint(ui, title, &format!("{} · {info}", branch.name));
    }

    fn files(&mut self, ui: &mut Ui, area: Rect, repo: &Repo) {
        let t = ui.t;
        if repo.files.is_empty() {
            let row = area.centered(area.w, 74.);
            ui.icon(row.split_top(28.).0, "\u{F012C}", 20., t.good);
            ui.label_in(
                row.split_top(28.).1,
                "Working tree clean",
                Style::new(size::BODY, weight::MEDIUM, t.muted),
                Align::Center,
            );
            return;
        }
        let staged = repo.staged();
        let groups = if staged > 0 && staged < repo.files.len() { 2 } else { 1 };
        self.begin(ui, area, (repo.files.len() + groups) as f32 * 30.);
        let mut index = 0;
        for (is_staged, files) in [(true, &repo.files[..staged]), (false, &repo.files[staged..])] {
            if files.is_empty() {
                continue;
            }
            let row = self.row(index, 30.);
            index += 1;
            if visible(row, area) {
                let (name, bulk) = pad(row, 6.).split_right(88.);
                let title = if is_staged { "Staged" } else { "Changes" };
                let (added, removed) = files.iter().fold((0, 0), |(a, d), f| (a + f.added, d + f.removed));
                let x = if added + removed > 0 {
                    counts(ui, name, added, removed)
                } else {
                    name.right()
                };
                widgets::section(
                    ui,
                    Rect {
                        w: (x - name.x).max(1.),
                        ..name
                    },
                    &format!("{title}   {}", files.len()),
                );
                if !repo.conflicts() && files.iter().any(|f| !f.reserved()) {
                    let op = if is_staged { Op::Unstage(None) } else { Op::Stage(None) };
                    self.link(ui, bulk, op.label(), Target::Run(op));
                }
            }
            for f in files {
                let b = self.row(index, 30.);
                index += 1;
                if !visible(b, area) {
                    continue;
                }
                let source = Source::File(f.clone());
                let selected = self.selected.as_ref() == Some(&source);
                let hot = widgets::row(
                    ui,
                    b,
                    ("git-file", &f.path, f.staged),
                    selected,
                    self.act(Target::Select(source)),
                );
                let (check, name) = b.split_left(34.);
                if f.reserved() {
                    ui.icon(check.centered(16., 16.), "\u{F0026}", 16., t.warn);
                    hint(ui, check, &f.reserved_message());
                } else {
                    widgets::checkbox(ui, check.centered(16., 16.), is_staged, hot);
                    let op = if is_staged {
                        Op::Unstage(Some(f.clone()))
                    } else {
                        Op::Stage(Some(f.clone()))
                    };
                    hint(
                        ui,
                        check,
                        if f.kind == 'U' {
                            "Stage the resolution"
                        } else {
                            op.label()
                        },
                    );
                    ui.hit(check, self.act(Target::Run(op)));
                }
                let (mark, name) = name.split_left(20.);
                let ink = match f.kind {
                    'A' | '?' => t.good,
                    'D' | 'U' => t.danger,
                    'R' => t.accent,
                    _ => t.warn,
                };
                caption(ui, mark, &f.kind.to_string(), ink);
                let end = if f.binary {
                    caption(ui, name.split_right(52.).1, "Binary", t.muted);
                    name.right() - 58.
                } else if f.added + f.removed > 0 {
                    counts(ui, name, f.added, f.removed)
                } else {
                    name.right() - 8.
                };
                let (dir, file) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
                let spans = [
                    (file.into(), Style::new(size::BODY, weight::MEDIUM, t.text)),
                    (format!("   {dir}"), Style::new(size::SMALL, weight::REGULAR, t.muted)),
                ];
                let text = ui.rich(&spans, size::BODY, Some((end - name.x).max(1.)), false, Some(1));
                ui.draw(&text, Point::new(name.x, name.y + (name.h - text.h) / 2.));
                hint(ui, name, &f.label());
            }
        }
        self.end(ui);
    }
}

impl View {
    fn commit_height(&self) -> f32 {
        if self.inputs[0].is_blank() { 130. } else { 190. }
    }

    fn field(&mut self, ui: &mut Ui, r: Rect, i: usize, placeholder: &str, focused: bool) {
        let input = &self.inputs[i];
        let focused = focused && self.field == Some(i);
        let t = ui.t;
        let inner = pad(r, 10.);
        let message = self.page == Page::Commit && i == 0;
        let (style, rows) = if message {
            let style = Style::mono(size::BODY, t.text);
            self.message_cols = ((inner.w - 4.) / ui.measure("0", style).max(1.)).floor().max(4.) as usize;
            (style, input.rows(self.message_cols))
        } else {
            (
                Style::new(size::BODY, weight::REGULAR, t.text),
                vec![(0, input.text().len())],
            )
        };
        let current = rows
            .iter()
            .rposition(|&(start, _)| input.cursor() >= start)
            .unwrap_or(0);
        let shown = (r.h / LINE).floor().max(1.) as usize;
        let first = current.saturating_sub(shown - 1);
        ui.panel(
            r,
            6.,
            if focused { t.field_focus } else { t.control },
            if focused { t.accent } else { t.stroke },
        );
        ui.clip(inner, 0.);
        if input.is_blank() {
            label(ui, inner, placeholder, t.faint);
        }
        for (row, &(start, end)) in rows.iter().enumerate().skip(first).take(shown) {
            let text = ui.line(&input.text()[start..end], style, None);
            let cx = |at: usize| text.layout.caret_x(at.clamp(start, end) - start) / ui.scale;
            let caret = cx(input.cursor());
            let x = if message {
                inner.x
            } else {
                inner.x - (caret - inner.w + 4.).max(0.)
            };
            let mid = r.y + (r.h - LINE * (shown - 1) as f32) * 0.5 + LINE * (row - first) as f32;
            let y = mid - text.h * 0.5;
            if focused && let Some(selection) = input.selection() {
                let (a, b) = (cx(selection.start), cx(selection.end));
                if b > a {
                    ui.fill(Rect::new(x + a, y, b - a, text.h), t.selection);
                }
            }
            ui.draw(&text, Point::new(x, y));
            if focused && row == current {
                let at = Point::new(x + caret, mid - 8.);
                widgets::caret(ui, ("git-field", i), at, 16.);
                self.caret = Some(Rect::new(at.x, at.y, 1., 16.));
            }
            self.field_hits.push(FieldLine {
                field: i,
                text,
                origin: Point::new(x, mid),
                start,
                scale: ui.scale,
            });
        }
        ui.unclip();
        ui.hit_with(r, self.act(Target::Field(i)), Cursor::Text);
        if message {
            hint(
                ui,
                r,
                "Leave blank to draft a message from staged changes with your subscription. Shift+Enter adds a line.",
            );
        }
    }

    pub(super) fn can_submit(&self, repo: &Repo) -> bool {
        if self.page != Page::Commit {
            return self.page == Page::Stash
                || (!self.inputs[0].is_blank() && (self.page != Page::PullRequest || !self.inputs[1].is_blank()));
        }
        let new = self.inputs[1].text().trim();
        repo.staged() > 0
            && !repo.conflicts()
            && (!repo.detached() || !new.is_empty())
            && (self.after != After::PullRequest
                || if new.is_empty() {
                    repo.can_pr()
                } else {
                    new != repo.base
                })
    }

    fn form_fields(&mut self, ui: &mut Ui, area: Rect, focused: bool, repo: &Repo, generating: bool) {
        let t = ui.t;
        ui.hline(area.x, area.y, area.w, t.hairline);
        if generating {
            let (text, cancel) = pad(area, 14.).split_right(82.);
            let status = ui.para(
                "You’ll see the draft here before you commit.",
                Style::new(size::BODY, weight::REGULAR, t.muted),
                text.w,
                Some(3),
            );
            ui.draw(&status, Point::new(text.x, text.y + (text.h - status.h) * 0.5));
            widgets::button(
                ui,
                cancel.centered(80., 34.),
                "Cancel",
                Button::Secondary,
                self.act(Target::Cancel),
            );
            return;
        }
        let min = match self.page {
            Page::PullRequest => 216.,
            Page::Worktree => 176.,
            Page::Commit => self.commit_height(),
            _ => 136.,
        };
        let scroll = area.h < min;
        if scroll {
            self.begin(ui, area, min);
        } else {
            ui.clip(area, 0.);
        }
        let mut r = pad(area, 14.);
        if scroll {
            r.y -= self.list_scroll;
        }
        let commit = self.page == Page::Commit;
        let (title, button, placeholders) = match self.page {
            Page::Commit => (
                if repo.staged() == 0 {
                    "Check files to stage".to_owned()
                } else {
                    format!("{} staged", repo.staged())
                },
                self.after.label(),
                vec![
                    "Leave blank to generate a commit message".into(),
                    if repo.detached() || (self.after == After::PullRequest && !repo.can_pr()) {
                        "New branch name".to_owned()
                    } else {
                        format!("New branch (optional) · currently {}", repo.branch_label())
                    },
                ],
            ),
            Page::Worktree => (
                format!("New worktree from {}", self.base),
                "Create worktree",
                vec!["New branch name".into(), "New folder path (optional)".into()],
            ),
            Page::Remote => (
                "Connect a repository".into(),
                "Add origin",
                vec!["HTTPS or SSH URL".into()],
            ),
            Page::Publish => (
                "Publish a private repository on GitHub".into(),
                "Publish privately",
                vec!["Repository name".into()],
            ),
            Page::Stash => (
                "Save working changes and untracked files".into(),
                "Stash changes",
                vec!["Stash message (optional)".into()],
            ),
            Page::PullRequest => (
                format!("Open a pull request from {}", repo.destination),
                "Create PR",
                vec![
                    "Pull request title".into(),
                    "Base branch".into(),
                    "Description (optional)".into(),
                ],
            ),
            _ => return,
        };
        let mut y = r.y + 6.;
        if !commit {
            label(ui, Rect::new(r.x, y, r.w, 40.), &title, t.text);
            y += 42.;
        }
        for (i, text) in placeholders.iter().enumerate() {
            let height = if commit && i == 0 { min - 97. } else { 33. };
            self.field(ui, Rect::new(r.x, y, r.w, height), i, text, focused);
            y += height + 7.;
        }
        let ready = self.can_submit(repo);
        let (state, go) = Rect::new(r.x, y + 5., r.w, 34.).split_right(widgets::button_width(ui, button));
        let (status, cancel) = state.split_right(78.);
        if commit {
            caption(ui, status, &title, t.muted);
        }
        widgets::button(ui, cancel, "Cancel", Button::Ghost, self.act(Target::Cancel));
        if ready {
            widgets::button(ui, go, button, Button::Primary, self.act(Target::Submit));
        } else {
            ui.round(go, 6., t.control);
            ui.label_in(
                go,
                button,
                Style::new(size::BODY, weight::MEDIUM, t.faint),
                Align::Center,
            );
            if repo.conflicts() {
                hint(ui, go, "Resolve and stage each conflict first.");
            } else if commit && repo.staged() == 0 {
                hint(ui, go, "Check the files you want to commit.");
            } else if commit {
                hint(ui, go, "Enter a new branch name.");
            }
        }
        if scroll {
            self.end(ui);
        } else {
            ui.unclip();
        }
    }

    fn confirmation(&mut self, ui: &mut Ui, area: Rect, repo: &Repo) {
        let t = ui.t;
        let op = self.confirm.as_ref().unwrap();
        let label = op.label();
        let danger = matches!(op, Op::Restore(..));
        let mut default = false;
        let details = match op {
            Op::Init => "Create a Git repository in this folder. Files stay untracked until you stage them.".to_owned(),
            Op::Restore(file, _) => format!(
                "Discard unstaged changes to {}? Git will restore the staged version. This can’t be undone.",
                file.path
            ),
            Op::Switch(b) => format!(
                "Switch from {} to {}. This affects every session using this folder. Git will keep compatible local changes.",
                repo.branch_label(),
                b.name
            ),
            Op::Create(name) => {
                format!("Create {name} and switch this checkout to it. Your local changes move with you.")
            }
            Op::Worktree { name, base, path } => format!(
                "Create {name} from {base} in {} and open the session launcher there.",
                path.display()
            ),
            Op::Commit {
                message,
                branch,
                push,
                pr,
            } => {
                let new = !branch.is_empty();
                default = !new && repo.is_default();
                let name = if new { branch } else { &repo.branch };
                let mut lines = format!(
                    "{} staged on {}{name}\n\n{message}",
                    repo.staged(),
                    if new { "new branch " } else { "" }
                );
                if *push {
                    lines.push_str(&format!(
                        "\n\nPush to {}/{}.",
                        repo.remote,
                        if new { name } else { &repo.destination }
                    ));
                }
                if *pr {
                    lines.push_str(&format!(
                        " Open a pull request into {} using the commit title.",
                        repo.base
                    ));
                }
                lines.push('\n');
                for file in repo.files.iter().take_while(|f| f.staged).take(100) {
                    lines.push_str(&format!("\n{}   {}", file.kind, file.label()));
                }
                if repo.staged() > 100 {
                    lines.push_str(&format!("\n… and {} more files", repo.staged() - 100));
                }
                lines
            }
            Op::Push { pr } => {
                default = repo.is_default() || repo.destination == repo.base;
                let mut text = format!("Push {} to {}.", repo.branch, repo.target());
                if *pr {
                    text.push_str(&format!(
                        " Open a pull request into {} with the latest commit title.",
                        repo.base
                    ));
                }
                text
            }
            Op::Pull => format!(
                "Fast-forward {} from {}. Git will stop if the branches have diverged.",
                repo.branch, repo.upstream
            ),
            Op::Fetch => format!(
                "Fetch the latest branches from {}. Your working files stay as they are.",
                repo.remote
            ),
            Op::Remote(url) => format!("Set origin to {url}."),
            Op::Publish(name) => format!(
                "Create the private repository {name} under your signed-in GitHub account and push {} to it.",
                repo.branch
            ),
            Op::Pr { title, base, body } => format!(
                "{}   ·   {} → {base}\n\n{title}\n{body}",
                repo.github.as_deref().unwrap_or_default(),
                repo.destination
            ),
            Op::CheckoutPr(number) => format!(
                "Check out pull request #{number} from {} in this folder. This updates the checkout for every session here.",
                repo.github.as_deref().unwrap_or_default()
            ),
            Op::Stash(message) => {
                format!(
                    "Save all tracked changes and untracked files as “{message}”, then remove them from the working tree."
                )
            }
            Op::Apply(id) => format!(
                "Apply stash {} to {}. The stash stays in the list. You may need to resolve conflicts.",
                &id[..8],
                repo.branch_label()
            ),
            _ => return,
        };
        let r = pad(area, 18.);
        let (body, footer) = r.split_bottom(64.);
        let (heading, body) = body.split_top(50.);
        ui.label_in(heading, label, Style::new(17., weight::SEMIBOLD, t.text), Align::Left);
        let (path, mut body) = body.split_top(26.);
        let full = repo.root.display().to_string();
        caption(ui, path, &full, t.muted);
        hint(ui, path, &full);
        if default {
            let (warn, rest) = body.split_top(36.);
            body = rest;
            caption(ui, warn, "You’re on the default branch.", t.warn);
        }
        let content = ui.para(
            &details,
            Style::new(size::BODY, weight::REGULAR, if danger { t.danger } else { t.text }),
            body.w,
            None,
        );
        self.begin(ui, body, content.h + 18.);
        ui.draw(&content, Point::new(body.x, body.y + 9. - self.list_scroll));
        self.end(ui);
        let (cancel, ok) = footer.split_right(widgets::button_width(ui, label));
        if matches!(self.confirm, Some(Op::Commit { .. })) {
            let edit = cancel.split_right(90.).0;
            self.link(
                ui,
                edit.split_left(54.).0.centered(54., 34.),
                "Edit",
                Target::EditMessage,
            );
        }
        widgets::button(
            ui,
            cancel.split_right(90.).1.centered(86., 34.),
            "Cancel",
            Button::Ghost,
            self.act(Target::Cancel),
        );
        widgets::button(
            ui,
            ok.centered(ok.w, 34.),
            label,
            if danger { Button::Danger } else { Button::Primary },
            self.act(Target::Confirm),
        );
    }
}

impl View {
    // Draw the two diff controls at the same stroke weight as the file actions.
    fn diff_toggle(&mut self, ui: &mut Ui, r: Rect, target: Target) {
        let columns = matches!(target, Target::Split);
        let (active, tip) = if columns {
            (self.split, if self.split { "Unified diff" } else { "Split diff" })
        } else {
            (
                self.ignore_spaces,
                if self.ignore_spaces {
                    "Show whitespace changes"
                } else {
                    "Ignore whitespace changes"
                },
            )
        };
        if active || ui.hovered(r) {
            ui.round(r, 5., if active { ui.t.selected } else { ui.t.hover });
        }
        let ink = if active {
            ui.t.accent
        } else if ui.hovered(r) {
            ui.t.text
        } else {
            ui.t.muted
        };
        let shape = r.centered(15., 12.);
        if columns {
            ui.outline(shape, 2., 1.25, ink);
            ui.vline(shape.x + 7., shape.y, shape.h, ink);
        } else {
            let bottom = shape.bottom() - 1.;
            ui.vline(shape.x, bottom - 4., 5., ink);
            ui.vline(shape.right() - 1., bottom - 4., 5., ink);
            ui.hline(shape.x, bottom, shape.w, ink);
            for x in [4., 10.] {
                ui.circle(Point::new(shape.x + x, shape.y + 4.), 1.3, ink);
            }
        }
        ui.hit(r, self.act(target));
        hint(ui, r, tip);
    }

    fn preview(&mut self, ui: &mut Ui, area: Rect) {
        let t = ui.t;
        let Some(source) = self.selected.as_ref() else {
            return;
        };
        let title = source.title();
        let spaces = !matches!(source, Source::Pull { .. });
        let file = matches!(source,Source::File(f) if f.kind != 'D');
        let restore = matches!(source, Source::File(f) if !f.staged && matches!(f.kind, 'M'|'D') && !f.binary)
            && !self.ignore_spaces
            && self.review.as_ref().is_some_and(|r| !r.truncated && !r.raw.is_empty());
        ui.clip(area, 0.);
        let (top, mut body) = area.split_top(38.);
        ui.fill(top, t.raised);
        ui.hline(top.x, top.y, top.w, t.hairline);
        ui.hline(top.x, top.bottom() - ui.hair(), top.w, t.hairline);
        let (mut name, expand) = pad(top, 8.).split_right(28.);
        self.icon(
            ui,
            expand.centered(26., 26.),
            if self.full_diff { FOLD } else { EXPAND },
            "Toggle full diff",
            self.full_diff,
            Target::Maximize,
        );
        for target in [Target::Split, Target::Spaces] {
            if !spaces && matches!(target, Target::Spaces) {
                continue;
            }
            let (rest, button) = name.split_right(28.);
            name = rest;
            self.diff_toggle(ui, button.centered(26., 26.), target);
        }
        for (show, icon, tip, active, target) in [
            (true, "\u{F018F}", "Copy patch", false, Target::Copy),
            (file, "\u{F03CC}", "Open working file", false, Target::OpenFile),
            (restore, "\u{F054C}", "Discard unstaged changes", false, Target::Discard),
        ] {
            if !show {
                continue;
            }
            let (rest, button) = name.split_right(28.);
            name = rest;
            self.icon(ui, button.centered(26., 26.), icon, tip, active, target);
        }
        if let Some(diff) = &self.review
            && name.w > 210.
        {
            name.w = (counts(ui, name, diff.added, diff.removed) - name.x).max(1.);
        }
        caption(ui, pad(name, 4.), &title, t.text);
        hint(ui, name, &format!("{title} · Shift+scroll to move sideways"));
        if self.review.as_ref().is_some_and(|r| r.truncated) {
            let (warning, rest) = body.split_top(26.);
            caption(
                ui,
                pad(warning, 12.),
                "Large diff. Only the first part is shown.",
                t.warn,
            );
            body = rest;
        }
        self.diff = body;
        let Some(review) = self.review.as_ref().filter(|r| !r.lines.is_empty()) else {
            let message = self.review_error.as_deref().unwrap_or(if self.review.is_none() {
                "Loading diff…"
            } else {
                "No visible changes."
            });
            let text = ui.para(
                message,
                Style::new(size::BODY, weight::MEDIUM, t.muted),
                (body.w - 28.).max(1.),
                Some(6),
            );
            ui.draw(&text, Point::new(body.x + 14., body.y + 14.));
            ui.unclip();
            return;
        };
        ui.clip(body, 0.);
        let rows = if self.split {
            review.split.len()
        } else {
            review.lines.len()
        };
        self.diff_end = (rows as f32 * LINE - body.h).max(0.);
        self.diff_scroll = self.diff_scroll.min(self.diff_end);
        let first = (self.diff_scroll / LINE) as usize;
        let last = (first + (body.h / LINE).ceil() as usize + 1).min(rows);
        let (left, right) = body.split_left((body.w / 2.).floor());
        for i in first..last {
            let row = |r: Rect| Rect::new(r.x, body.y + i as f32 * LINE - self.diff_scroll, r.w, LINE);
            if self.split {
                let (a, b) = review.split[i];
                if let Some(n) = a
                    && a == b
                    && review.lines[n].kind != review::Kind::Context
                {
                    draw_line(ui, row(body), &review.lines[n], None, 0.);
                } else {
                    if let Some(n) = a {
                        draw_line(ui, row(left), &review.lines[n], Some(false), self.horizontal);
                    }
                    if let Some(n) = b {
                        draw_line(ui, row(right), &review.lines[n], Some(true), self.horizontal);
                    }
                }
            } else {
                draw_line(ui, row(body), &review.lines[i], None, self.horizontal);
            }
        }
        if self.split {
            ui.vline(right.x, body.y, body.h, t.stroke);
        }
        widgets::scrollbar(ui, body, rows as f32 * LINE, body.h, self.diff_scroll, 0.9);
        ui.unclip();
        ui.unclip();
    }
}

fn draw_line(ui: &mut Ui, r: Rect, line: &review::Line, side: Option<bool>, offset: f32) {
    use review::Kind::*;
    let t = ui.t;
    let (text, mark, fill) = match line.kind {
        Add => (t.text, "+", Some(t.good)),
        Delete => (t.text, "−", Some(t.danger)),
        Hunk => (t.muted, "", Some(t.accent)),
        File => (t.text, "", Some(t.muted)),
        Note => (t.muted, "", None),
        Context => (t.text, "", None),
    };
    if let Some(color) = fill {
        ui.fill(r, color.with_alpha(if line.kind == Hunk { 0.06 } else { 0.105 }));
    }
    let mut area = r.split_left(4.).1;
    if matches!(line.kind, Add | Delete | Context) {
        for (right, n) in [(false, line.left), (true, line.right)] {
            if side.is_some_and(|s| s != right) {
                continue;
            }
            let (number, rest) = area.split_left(35.);
            area = rest;
            if let Some(n) = n {
                ui.label_in(number, &n.to_string(), Style::mono(11., t.faint), Align::Right);
            }
        }
        let (sign, rest) = area.split_left(20.);
        area = rest;
        ui.label_in(sign, mark, Style::mono(12., fill.unwrap_or(t.muted)), Align::Center);
    } else {
        area = area.split_left(7.).1;
    }
    ui.clip(area, 0.);
    let style = if line.kind == File {
        Style::new(size::BODY, weight::SEMIBOLD, text)
    } else {
        Style::mono(12., text)
    };
    let line = ui.line(&line.text, style, None);
    ui.draw(&line, Point::new(area.x - offset, area.y + (area.h - line.h) * 0.5));
    ui.unclip();
}
