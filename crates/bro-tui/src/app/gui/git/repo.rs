//! Local checkout model and Git operations. Only the worker calls this module.
//! Use the checkout root, including in linked worktrees, and literal pathspecs.
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashMap,
    io::{BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use super::{Notice, review::Source};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct File {
    pub path: String,
    pub old: Option<String>,
    pub kind: char,
    pub staged: bool,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
}

impl File {
    /// Do not open a Windows device as a working file. A tracked deletion
    /// still needs to be stageable, and index entries can always be unstaged.
    pub fn reserved(&self) -> bool {
        cfg!(windows) && !self.staged && self.kind != 'D' && reserved_path(&self.path)
    }

    pub fn reserved_message(&self) -> String {
        reserved_message(&self.path)
    }

    pub fn paths(&self) -> Vec<&str> {
        let mut paths = vec![self.path.as_str()];
        if let Some(old) = &self.old {
            paths.push(old);
        }
        paths
    }

    pub fn label(&self) -> String {
        match &self.old {
            Some(old) => format!("{old} → {}", self.path),
            None => self.path.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Branch {
    pub name: String,
    pub reference: String,
    pub remote: bool,
    pub checkout: Option<PathBuf>,
    pub last: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Commit {
    pub id: String,
    pub subject: String,
    pub author: String,
    pub date: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Repo {
    pub root: PathBuf,
    pub initialized: bool,
    pub head: String,
    pub branch: String,
    pub upstream: String,
    pub ahead: usize,
    pub behind: usize,
    pub files: Vec<File>,
    changed_paths: usize,
    // The exact index entries that were shown in the commit review.
    index: Vec<String>,
    pub branches: Vec<Branch>,
    pub base: String,
    pub remote: String,
    pub destination: String,
    // Never show credentials embedded in a configured URL in the GUI. Check
    // that the push destination hasn't changed while confirmation was open.
    push_url: Option<String>,
    pub github: Option<String>,
    pub history: Vec<Commit>,
    pub stashes: Vec<(String, String)>,
}

impl Repo {
    pub fn detached(&self) -> bool {
        self.branch.is_empty()
    }

    pub fn branch_label(&self) -> String {
        if self.detached() {
            format!("Detached at {}", self.head.chars().take(8).collect::<String>())
        } else {
            self.branch.clone()
        }
    }

    pub fn is_default(&self) -> bool {
        self.branch == self.base || matches!(self.branch.as_str(), "main" | "master" | "trunk")
    }

    pub fn changed(&self) -> usize {
        // A path may have both staged and unstaged changes.
        self.changed_paths
    }

    pub fn staged(&self) -> usize {
        self.index.len()
    }

    pub fn conflicts(&self) -> bool {
        self.files.iter().any(|f| f.kind == 'U')
    }

    pub fn target(&self) -> String {
        format!("{}/{}", self.remote, self.destination)
    }

    pub fn can_push(&self) -> bool {
        !self.detached() && !self.remote.is_empty() && self.behind == 0
    }

    pub fn can_pr(&self) -> bool {
        self.can_push() && self.github.is_some() && self.destination != self.base
    }
}

fn command(dir: &Path, program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .env("GIT_PAGER", "cat")
        .env("LC_ALL", "C");
    for var in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_WORK_TREE",
        "GIT_PREFIX",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

const GIT_OUTPUT: &str = "\n\nGit output\n";

fn reserved_path(path: &str) -> bool {
    path.split(['/', '\\']).any(bro_core::util::windows_reserved_name)
}

fn reserved_message(path: &str) -> String {
    format!("“{path}” uses a reserved Windows name. Rename it or add its path to .git/info/exclude.")
}

pub(super) fn error_preview(message: &str) -> &str {
    message.split_once(GIT_OUTPUT).map_or(message, |(reason, _)| reason)
}

/// Git can print one line-ending warning per file before it reports the
/// failure. Keep the original output for Copy full message, after the reason.
pub(super) fn git_failure(op: &str, output: &str) -> String {
    let output = output.trim();
    if cfg!(windows) && op == "add" {
        for line in output.lines() {
            let path = line
                .strip_prefix("error: unable to index file '")
                .or_else(|| line.strip_prefix("error: invalid path '"))
                .and_then(|p| p.strip_suffix('\''));
            if let Some(path) = path.filter(|p| reserved_path(p)) {
                return format!("{}{GIT_OUTPUT}{output}", reserved_message(path));
            }
        }
    }
    let cause = output
        .lines()
        .find(|line| line.starts_with("error: ") || line.starts_with("fatal: "));
    if let Some(cause) = cause.filter(|line| !output.starts_with(*line)) {
        let reason = cause.split_once(": ").map_or(cause, |(_, reason)| reason);
        return format!("git {op} failed. {reason}{GIT_OUTPUT}{output}");
    }
    format!("git {op} failed. {output}")
}

fn run(dir: &Path, program: &str, args: &[&str]) -> Result<String> {
    run_with_input(dir, program, args, Stdio::null())
}

fn run_with_input(dir: &Path, program: &str, args: &[&str], input: Stdio) -> Result<String> {
    // Scope literal pathspecs to commands which take user filenames. Inheriting
    // this setting in stash breaks its own internal cleanup of untracked files.
    let mut cmd = command(dir, program);
    if program == "git" && matches!(args[0], "add" | "rm" | "restore") {
        cmd.arg("--literal-pathspecs");
    }
    let result = cmd.stdin(input).args(args).output().with_context(|| {
        if program == "gh" {
            "Can't start GitHub CLI. Install gh and sign in with gh auth login."
        } else {
            "Can't start Git. Check the folder and your Git installation."
        }
    })?;
    if !result.status.success() {
        let error = if result.stderr.is_empty() {
            &result.stdout
        } else {
            &result.stderr
        };
        let output = String::from_utf8_lossy(error);
        if program == "git" {
            bail!("{}", git_failure(args[0], &output));
        }
        bail!("{program} {} failed. {}", args[0], output.trim());
    }
    // Refuse an unrepresentable filename instead of targeting another file.
    String::from_utf8(result.stdout).context("Git returned text that isn't UTF-8.")
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String> {
    run(dir, "git", args)
}

/// Bound the preview even for a generated file with a single very long line.
pub(super) fn patch(dir: &Path, program: &str, args: &[&str], no_index: bool) -> Result<(String, bool)> {
    limited_patch(dir, program, args, no_index, 2 * 1024 * 1024)
}

pub(super) fn limited_patch(
    dir: &Path,
    program: &str,
    args: &[&str],
    no_index: bool,
    limit: usize,
) -> Result<(String, bool)> {
    let mut cmd = command(dir, program);
    if args[0] == "diff" {
        cmd.arg("--literal-pathspecs");
    }
    let mut child = cmd
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Can't start {program} to load this diff."))?;
    let mut data = Vec::new();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut error = Vec::new();
        let _ = stderr.take(65536).read_to_end(&mut error);
        error
    });
    let read = stdout.take((limit + 1) as u64).read_to_end(&mut data);
    let truncated = data.len() > limit;
    if truncated || read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let error = errors.join().unwrap_or_default();
    read?;
    if !(truncated || status.success() || (no_index && status.code() == Some(1))) {
        bail!("Can't load this diff. {}", String::from_utf8_lossy(&error).trim());
    }
    data.truncate(limit);
    Ok((String::from_utf8_lossy(&data).into_owned(), truncated))
}

fn status(dir: &Path) -> Result<Repo> {
    ensure!(dir.is_dir(), "The session folder no longer exists.");
    let Some(root) = bro_core::projects::git_root(dir) else {
        return Ok(Repo {
            root: dir.to_owned(),
            ..Default::default()
        });
    };
    let raw = git(
        &root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "--renames",
            "-z",
        ],
    )?;
    parse_status(root, &raw)
}

fn parse_status(root: PathBuf, raw: &str) -> Result<Repo> {
    let mut repo = Repo {
        root,
        initialized: true,
        ..Default::default()
    };
    let mut records = raw.split_terminator('\0');
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# branch.") {
            if let Some(head) = header.strip_prefix("oid ").filter(|s| *s != "(initial)") {
                repo.head = head.into();
            } else if let Some(branch) = header.strip_prefix("head ").filter(|s| *s != "(detached)") {
                repo.branch = branch.into();
            } else if let Some(upstream) = header.strip_prefix("upstream ") {
                repo.upstream = upstream.into();
            } else if let Some(counts) = header.strip_prefix("ab +").and_then(|c| c.split_once(" -")) {
                repo.ahead = counts.0.parse()?;
                repo.behind = counts.1.parse()?;
            }
            continue;
        }
        let Some((tag, rest)) = record.split_once(' ') else {
            continue;
        };
        let mut old = None;
        let (x, y, path) = match tag {
            "?" => ('.', '?', rest),
            "u" => (
                '.',
                'U',
                rest.splitn(10, ' ').nth(9).context("Invalid conflict record")?,
            ),
            "1" | "2" => {
                let count = if tag == "2" { 9 } else { 8 };
                let fields: Vec<_> = rest.splitn(count, ' ').collect();
                ensure!(
                    fields.len() == count && fields[0].len() == 2,
                    "Invalid Git status record."
                );
                let xy = fields[0].as_bytes();
                if tag == "2" {
                    old = Some(records.next().context("Missing rename source")?.to_owned());
                }
                if xy[0] != b'.' {
                    // XY and worktree mode can change without changing the staged version.
                    repo.index
                        .push(format!("{} {} {} {:?}", fields[3], fields[6], fields[count - 1], old));
                }
                (xy[0] as char, xy[1] as char, fields[count - 1])
            }
            _ => continue,
        };
        repo.changed_paths += 1;
        for (staged, kind) in [(true, x), (false, y)] {
            if kind != '.' {
                repo.files.push(File {
                    path: path.into(),
                    old: if kind == 'R' { old.clone() } else { None },
                    kind,
                    staged,
                    added: 0,
                    removed: 0,
                    binary: false,
                });
            }
        }
    }
    repo.files.sort_by_key(|file| !file.staged);
    Ok(repo)
}

pub(super) fn scan(dir: &Path, detailed: bool) -> Result<Repo> {
    let mut repo = status(dir)?;
    if !repo.initialized || !detailed {
        return Ok(repo);
    }
    let root = &repo.root;
    for staged in [false, true] {
        if !repo.files.iter().any(|f| f.staged == staged && f.kind != '?') {
            continue;
        }
        let mut args = vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--find-renames",
            "--numstat",
            "-z",
        ];
        if staged {
            args.push("--cached");
        }
        let stats = git(root, &args)?;
        let mut counts = HashMap::new();
        let mut records = stats.split_terminator('\0');
        while let Some(record) = records.next() {
            let mut fields = record.splitn(3, '\t');
            if let (Some(a), Some(d), Some(path)) = (fields.next(), fields.next(), fields.next()) {
                // A rename in --numstat -z is followed by two separate NUL fields.
                let path = if path.is_empty() {
                    records.nth(1).context("Missing rename path")?
                } else {
                    path
                };
                counts.insert(path, (a.parse().unwrap_or(0), d.parse().unwrap_or(0), a == "-"));
            }
        }
        for file in repo.files.iter_mut().filter(|f| f.staged == staged) {
            if let Some(&(a, d, binary)) = counts.get(file.path.as_str()) {
                file.added = a;
                file.removed = d;
                file.binary = binary;
            }
        }
    }
    // Git's numstat omits untracked paths. Only read small regular files, with
    // a total budget, so an unignored build folder doesn't stall refresh.
    let mut remaining = 4 * 1024 * 1024;
    for file in repo
        .files
        .iter_mut()
        .filter(|f| f.kind == '?' && !f.reserved())
        .take(256)
    {
        let path = root.join(&file.path);
        let Ok(meta) = path.symlink_metadata() else { continue };
        if !meta.is_file() || meta.len() > remaining.min(512 * 1024) {
            continue;
        }
        let Ok(input) = std::fs::File::open(&path) else {
            continue;
        };
        let mut data = Vec::new();
        if input.take(meta.len()).read_to_end(&mut data).is_err() {
            continue;
        }
        remaining -= data.len() as u64;
        file.binary = data.contains(&0);
        if !file.binary && !data.is_empty() {
            file.added = data.iter().filter(|b| **b == b'\n').count() + usize::from(!data.ends_with(b"\n"));
        }
    }
    let remotes = git(root, &["remote"])?;
    repo.remote = remotes
        .lines()
        .find(|r| *r == "origin")
        .or_else(|| remotes.lines().next())
        .unwrap_or_default()
        .into();
    repo.destination = repo.branch.clone();
    let refs = git(
        root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%00%(symref)%00%(upstream:remotename)%00%(upstream:remoteref)%00%(worktreepath)%00%(subject)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    let mut defaults = HashMap::new();
    for row in refs.lines() {
        let cols: Vec<_> = row.splitn(6, '\0').collect();
        let [reference, sym, upstream, dest, checkout, last] = cols[..] else {
            continue;
        };
        let remote = reference.starts_with("refs/remotes/");
        let name = reference
            .strip_prefix(if remote { "refs/remotes/" } else { "refs/heads/" })
            .unwrap_or(reference);
        if !sym.is_empty() {
            if let Some(host) = name.strip_suffix("/HEAD")
                && let Some(base) = sym.strip_prefix(&format!("refs/remotes/{host}/"))
            {
                defaults.insert(host, base);
            }
            continue;
        }
        if !remote && name == repo.branch && !upstream.is_empty() {
            repo.remote = upstream.into();
            repo.destination = dest.strip_prefix("refs/heads/").unwrap_or(name).into();
        }
        repo.branches.push(Branch {
            name: name.into(),
            reference: reference.into(),
            remote,
            checkout: (!checkout.is_empty()).then(|| PathBuf::from(checkout)),
            last: last.into(),
        });
    }
    repo.base = defaults
        .get(repo.remote.as_str())
        .copied()
        .or_else(|| {
            ["main", "master", "trunk"]
                .into_iter()
                .find(|base| repo.branches.iter().any(|b| b.name == *base))
        })
        .unwrap_or("main")
        .into();
    if !repo.remote.is_empty()
        && let Ok(url) = git(root, &["remote", "get-url", "--push", "--", &repo.remote])
    {
        repo.github = github_repo(url.trim());
        repo.push_url = Some(url);
    }
    if !repo.head.is_empty() {
        let log = git(
            root,
            &[
                "log",
                "-100",
                "--no-show-signature",
                "--format=%H%x00%an%x00%as%x00%s",
                "HEAD",
                "--",
            ],
        )?;
        repo.history = log
            .lines()
            .filter_map(|row| {
                let mut fields = row.splitn(4, '\0');
                Some(Commit {
                    id: fields.next()?.into(),
                    author: fields.next()?.into(),
                    date: fields.next()?.into(),
                    subject: fields.next()?.into(),
                })
            })
            .collect();
    }
    repo.stashes = git(root, &["stash", "list", "--format=%H%x00%gs"])?
        .lines()
        .filter_map(|s| s.split_once('\0').map(|(id, subject)| (id.into(), subject.into())))
        .collect();
    Ok(repo)
}

fn github_repo(url: &str) -> Option<String> {
    let path = ["https://github.com/", "git@github.com:", "ssh://git@github.com/"]
        .iter()
        .find_map(|prefix| url.strip_prefix(prefix))?
        .trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    (valid_name(owner) && valid_name(name)).then(|| path.into())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub is_draft: bool,
    pub is_cross_repository: bool,
}

pub(super) fn pull_requests(repo: &Repo) -> Result<Vec<PullRequest>> {
    let name = repo.github.as_deref().context("Select a GitHub repository.")?;
    let json = run(
        &repo.root,
        "gh",
        &[
            "pr",
            "list",
            "--repo",
            name,
            "--limit",
            "100",
            "--json",
            "number,title,url,headRefName,baseRefName,isDraft,isCrossRepository",
        ],
    )?;
    Ok(serde_json::from_str(&json)?)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Init,
    Stage(Option<File>),
    Unstage(Option<File>),
    Restore(File, String),
    Switch(Branch),
    Create(String),
    Worktree {
        name: String,
        base: String,
        path: PathBuf,
    },
    Commit {
        message: String,
        branch: String,
        push: bool,
        pr: bool,
    },
    Push {
        pr: bool,
    },
    Fetch,
    Pull,
    Remote(String),
    Publish(String),
    Pr {
        title: String,
        base: String,
        body: String,
    },
    CheckoutPr(u64),
    Stash(String),
    Apply(String),
}

impl Op {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Init => "Initialize Git",
            Self::Stage(Some(_)) => "Stage file",
            Self::Stage(None) => "Stage all",
            Self::Unstage(Some(_)) => "Unstage file",
            Self::Unstage(None) => "Unstage all",
            Self::Restore(..) => "Discard changes",
            Self::Switch(_) => "Switch branch",
            Self::Create(_) => "Create branch",
            Self::Worktree { .. } => "Create worktree",
            Self::Commit { pr: true, .. } => "Commit, push & PR",
            Self::Commit { push: true, .. } => "Commit & push",
            Self::Commit { .. } => "Commit",
            Self::Push { pr: true } => "Push & create PR",
            Self::Push { .. } => "Push",
            Self::Fetch => "Fetch",
            Self::Pull => "Pull",
            Self::Remote(_) => "Add origin",
            Self::Publish(_) => "Publish privately",
            Self::Pr { .. } => "Create PR",
            Self::CheckoutPr(_) => "Check out PR",
            Self::Stash(_) => "Stash changes",
            Self::Apply(_) => "Apply stash",
        }
    }
}

fn check_branch(dir: &Path, name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && !name.starts_with('-') && !name.contains("@{"),
        "Choose a valid branch name."
    );
    git(dir, &["check-ref-format", "--branch", name])?;
    Ok(())
}

fn push(repo: &Repo, branch: &str, new: bool) -> Result<()> {
    ensure!(
        !repo.remote.is_empty() && !repo.remote.starts_with('-'),
        "Add a remote first."
    );
    ensure!(new || repo.can_push(), "Pull upstream changes before pushing.");
    let target = if new { branch } else { &repo.destination };
    let mut args = vec!["push"];
    if new || repo.upstream.is_empty() {
        args.push("--set-upstream");
    }
    let refspec = format!("refs/heads/{branch}:refs/heads/{target}");
    args.extend(["--", &repo.remote, &refspec]);
    git(&repo.root, &args)?;
    Ok(())
}

fn pr(repo: &Repo, branch: &str, title: &str, base: &str, body: &str) -> Result<String> {
    let name = repo.github.as_deref().context("This remote isn't on GitHub.")?;
    ensure!(
        !title.is_empty() && !base.is_empty() && base != branch,
        "Enter a title and a different base branch."
    );
    run(
        &repo.root,
        "gh",
        &[
            "pr", "create", "--repo", name, "--head", branch, "--base", base, "--title", title, "--body", body,
        ],
    )
}

/// Recheck the panel's snapshot before sending staged data and before any write.
pub(super) fn verify(repo: &Repo, op: &Op) -> Result<Repo> {
    let dir = &repo.root;
    let current = status(dir)?;
    ensure!(
        current.root == *dir
            && current.initialized == repo.initialized
            && current.head == repo.head
            && current.branch == repo.branch,
        "The checkout changed. Refresh and try again."
    );
    ensure!(
        current.index == repo.index,
        "Staged files changed. Review the index and try again."
    );
    if matches!(
        op,
        Op::Push { .. } | Op::Commit { push: true, .. } | Op::Pull | Op::Fetch | Op::CheckoutPr(_) | Op::Pr { .. }
    ) {
        let push_url = git(dir, &["remote", "get-url", "--push", "--", &repo.remote])?;
        ensure!(
            repo.push_url.as_ref() == Some(&push_url) && current.upstream == repo.upstream,
            "The remote or upstream changed. Review the destination again."
        );
    }
    if let Op::Commit { branch, push, pr, .. } = op {
        ensure!(
            current.staged() > 0 && !current.conflicts(),
            "Stage your changes and resolve conflicts first."
        );
        if branch.is_empty() {
            ensure!(!repo.detached(), "Choose a branch before committing.");
        } else {
            check_branch(dir, branch)?;
        }
        ensure!(
            !*pr || (*push
                && repo.github.is_some()
                && (if branch.is_empty() { &repo.destination } else { branch }) != &repo.base),
            "Choose a feature branch before creating a pull request."
        );
    }
    Ok(current)
}

/// Only take the exceptional path when the freshly verified status contains
/// device names. Send all eligible paths in one Git operation so large repos
/// don't hit the Windows command-line limit or leave a partially staged batch.
fn stage_all(current: &Repo) -> Result<Notice> {
    ensure!(!current.conflicts(), "Resolve and stage each conflict first.");
    let changes = &current.files[current.staged()..];
    let skipped: Vec<_> = changes
        .iter()
        .filter(|f| f.reserved())
        .map(|f| f.path.clone())
        .collect();
    if skipped.is_empty() {
        git(&current.root, &["add", "-A", "--", "."])?;
        return Ok(Notice::Success("Staged all changes.".into()));
    }
    let count = changes.len() - skipped.len();
    if count > 0 {
        // An anonymous file avoids pipe backpressure when Git prints many
        // line-ending warnings. Never change ignore files or Git configuration.
        let mut input = tempfile::tempfile().context("Can't prepare the list of files to stage.")?;
        {
            let mut paths = BufWriter::new(&mut input);
            for file in changes.iter().filter(|f| !f.reserved()) {
                for path in file.paths() {
                    paths.write_all(path.as_bytes())?;
                    paths.write_all(&[0])?;
                }
            }
            paths.flush()?;
        }
        input.rewind()?;
        run_with_input(
            &current.root,
            "git",
            &["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
            input.into(),
        )?;
    }
    let staged = match count {
        0 => "Nothing staged.".to_string(),
        1 => "Staged 1 change.".to_string(),
        n => format!("Staged {n} changes."),
    };
    let summary = if skipped.len() == 1 {
        format!("{staged} Skipped “{}” because Windows reserves that name.", skipped[0])
    } else {
        format!(
            "{staged} Skipped {} paths with reserved Windows names. Copy this message for the list.",
            skipped.len()
        )
    };
    Ok(Notice::Skipped {
        summary,
        paths: skipped,
    })
}

pub(super) fn execute(repo: &Repo, op: &Op) -> Result<Notice> {
    let dir = &repo.root;
    let current = verify(repo, op)?;
    let output = match op {
        Op::Init => {
            ensure!(!repo.initialized, "Already a Git repository.");
            let result = git(dir, &["init"])?;
            bro_core::projects::clear_cache();
            result
        }
        Op::Stage(None) => return stage_all(&current),
        Op::Stage(Some(file)) => {
            ensure!(!file.reserved(), "{}", file.reserved_message());
            let mut args = vec!["add", "-A", "--"];
            args.extend(file.paths());
            git(dir, &args)?
        }
        Op::Unstage(file) => {
            let mut args = if repo.head.is_empty() {
                vec!["rm", "--cached", "-r", "--"]
            } else {
                vec!["restore", "--staged", "--"]
            };
            if let Some(file) = file {
                args.extend(file.paths());
            } else {
                args.push(".");
            }
            git(dir, &args)?
        }
        Op::Restore(file, original) => {
            ensure!(
                !file.staged && matches!(file.kind, 'M' | 'D'),
                "Only tracked working changes can be discarded."
            );
            let now = super::review::load(dir, &Source::File(file.clone()), false)?;
            ensure!(
                !now.truncated && now.raw == *original && !file.binary,
                "This file changed. Review the new diff first."
            );
            git(dir, &["restore", "--worktree", "--", &file.path])?
        }
        Op::Create(name) => {
            check_branch(dir, name)?;
            git(dir, &["switch", "--no-track", "-c", name])?
        }
        Op::Switch(branch) => {
            if branch.remote {
                git(dir, &["switch", "--track", "--", &branch.name])?
            } else {
                git(dir, &["switch", "--no-guess", "--", &branch.name])?
            }
        }
        Op::Worktree { name, base, path } => {
            check_branch(dir, name)?;
            ensure!(
                path.is_absolute() && !path.exists(),
                "Choose a new folder for the worktree."
            );
            git(
                dir,
                &[
                    "worktree",
                    "add",
                    "--no-track",
                    "-b",
                    name,
                    "--",
                    path.to_str().context("Invalid folder name")?,
                    base,
                ],
            )?
        }
        Op::Commit {
            message,
            branch,
            push: publish,
            pr: open,
        } => {
            ensure!(!message.trim().is_empty(), "Generate or enter a commit message first.");
            let new = !branch.is_empty();
            if new {
                git(dir, &["switch", "--no-track", "-c", branch])?;
            }
            let name = if new { branch } else { &repo.branch };
            let output = git(dir, &["commit", "-m", message])?;
            if *publish {
                push(repo, name, new).context("Committed locally. Push failed")?;
            }
            if *open {
                let target = if new { name } else { &repo.destination };
                return pr(repo, target, message.lines().next().unwrap_or_default(), &repo.base, "")
                    .map(Notice::Success)
                    .context("Committed and pushed. Couldn't create the pull request");
            }
            output
        }
        Op::Push { pr: open } => {
            push(repo, &repo.branch, false)?;
            if *open {
                let title = &repo.history.first().context("No commits yet.")?.subject;
                return pr(repo, &repo.destination, title, &repo.base, "")
                    .map(Notice::Success)
                    .context("Pushed. Couldn't create the pull request");
            }
            "Pushed to ".to_owned() + &repo.target()
        }
        Op::Pull => {
            ensure!(!repo.upstream.is_empty(), "Set an upstream branch first.");
            git(dir, &["pull", "--ff-only", "--no-rebase"])?
        }
        Op::Fetch => git(dir, &["fetch", "--", &repo.remote])?,
        Op::Remote(url) => {
            ensure!(
                url.starts_with("https://") || url.starts_with("git@") || url.starts_with("ssh://"),
                "Use an HTTPS or SSH remote URL."
            );
            git(dir, &["remote", "add", "origin", url])?
        }
        Op::Publish(name) => {
            ensure!(valid_name(name), "Enter a repository name without spaces.");
            run(
                dir,
                "gh",
                &[
                    "repo",
                    "create",
                    name,
                    "--private",
                    "--source=.",
                    "--remote=origin",
                    "--push",
                ],
            )?
        }
        Op::Pr { title, base, body } => pr(repo, &repo.destination, title, base, body)?,
        Op::CheckoutPr(number) => {
            ensure!(
                current.files.is_empty(),
                "Commit or stash local changes before checking out a pull request."
            );
            let name = repo.github.as_deref().context("Select a GitHub repository.")?;
            run(dir, "gh", &["pr", "checkout", &number.to_string(), "--repo", name])?
        }
        Op::Stash(message) => git(dir, &["stash", "push", "--include-untracked", "-m", message])?,
        Op::Apply(id) => git(dir, &["stash", "apply", id])?,
    };
    Ok(Notice::Success(if output.trim().is_empty() {
        format!("{} complete", op.label())
    } else {
        output.trim().into()
    }))
}
