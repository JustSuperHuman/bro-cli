use super::*;

use repo::{execute, git, scan};
use std::{fs, path::Path};
use tempfile::TempDir;

fn fresh() -> TempDir {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let empty = scan(dir, true).unwrap();
    assert!(!empty.initialized);
    execute(&empty, &Op::Init).unwrap();
    for (key, value) in [
        ("user.name", "Bro test"),
        ("user.email", "bro@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("core.hooksPath", ".git/no-hooks"),
    ] {
        git(dir, &["config", "--local", key, value]).unwrap();
    }
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"]).unwrap();
    temp
}

fn repo_with_commit() -> TempDir {
    let temp = fresh();
    fs::write(temp.path().join("notes.txt"), "hello\nworld\n").unwrap();
    git(temp.path(), &["add", "notes.txt"]).unwrap();
    git(temp.path(), &["commit", "-m", "First"]).unwrap();
    temp
}

fn do_op(dir: &Path, op: Op) {
    execute(&scan(dir, true).unwrap(), &op).unwrap();
}

#[test]
fn git_errors_lead_with_the_cause_and_keep_the_original_output() {
    let warnings = "warning: in the working copy of 'a', LF will be replaced by CRLF\n".repeat(1000);
    let output = format!("{warnings}error: open('locked.txt'): Permission denied\nfatal: adding files failed");
    let notice = repo::git_failure("add", &output);
    assert_eq!(
        repo::error_preview(&notice),
        "git add failed. open('locked.txt'): Permission denied"
    );
    assert!(notice.ends_with(&output));
    let fatal = repo::git_failure("fetch", "warning: redirected\nfatal: repository unavailable");
    assert!(fatal.starts_with("git fetch failed. repository unavailable"));
    let direct = "fatal: cannot lock ref\n\nTry again later.";
    assert_eq!(repo::git_failure("pull", direct), format!("git pull failed. {direct}"));
    assert_eq!(repo::error_preview(direct), direct);
}

#[cfg(windows)]
#[test]
fn stage_reports_the_reserved_windows_path_behind_line_ending_warnings() {
    let output = "warning: in the working copy of '.easignore', LF will be replaced by CRLF\r\n\
        error: short read while indexing NUL\r\n\
        error: NUL: failed to insert into database\r\n\
        error: unable to index file 'NUL'\r\n\
        fatal: adding files failed";
    let notice = repo::git_failure("add", output);
    let reason = repo::error_preview(&notice);
    assert!(reason.contains("NUL") && reason.contains("reserved Windows name"));
    assert!(reason.contains(".git/info/exclude"));
    assert!(notice.ends_with(output));
    assert!(repo::git_failure("add", "error: invalid path 'docs/aux.txt'").starts_with("“docs/aux.txt”"));
    assert!(!repo::git_failure("add", "error: invalid path 'docs/null.txt'").contains("reserved Windows"));
}

#[cfg(windows)]
#[test]
fn stage_all_skips_devices_in_one_large_literal_batch_and_leaves_them_visible() {
    let temp = repo_with_commit();
    let dir = temp.path();
    fs::write(dir.join("removed.txt"), "delete me").unwrap();
    git(dir, &["add", "removed.txt"]).unwrap();
    git(dir, &["commit", "-m", "Before deletion"]).unwrap();
    fs::remove_file(dir.join("removed.txt")).unwrap();
    fs::write(dir.join("notes.txt"), "first version").unwrap();
    git(dir, &["add", "notes.txt"]).unwrap();
    fs::write(dir.join("notes.txt"), "second version").unwrap();
    fs::write(dir.join("-[a] café.rs"), "literal").unwrap();
    // The list exceeds the Windows process command-line limit.
    for n in 0..300 {
        fs::write(dir.join(format!("{n:03}-{}.txt", "x".repeat(110))), "valid").unwrap();
    }
    let snapshot = scan(dir, true).unwrap();
    let exclude = dir.join(".git/info/exclude");
    let before = fs::read(&exclude).ok();
    // The verbatim path lets us create actual files, not device handles.
    // They arrive after the scan, so the worker must recheck the live status.
    let root = dir.canonicalize().unwrap();
    fs::create_dir(root.join("[nested]")).unwrap();
    let devices = ["NUL", "[nested]/aux.txt", "[nested]/Lpt1.bak"];
    for name in devices {
        fs::write(root.join(name), "keep this").unwrap();
    }
    let notice = execute(&snapshot, &Op::Stage(None)).unwrap();
    assert!(matches!(&notice, Notice::Skipped { paths, .. } if paths.len() == 3));
    let full = notice.full_text();
    for name in devices {
        assert!(full.contains(name), "{full}");
        assert_eq!(fs::read(root.join(name)).unwrap(), b"keep this");
    }
    assert_eq!(fs::read(&exclude).ok(), before);
    let after = scan(dir, true).unwrap();
    assert_eq!(after.staged(), 303);
    assert_eq!(after.files.iter().filter(|f| f.reserved()).count(), 3);
    assert_eq!(git(dir, &["show", ":notes.txt"]).unwrap(), "second version");
    assert_eq!(git(dir, &["show", ":-[a] café.rs"]).unwrap(), "literal");
    assert!(git(dir, &["show", ":removed.txt"]).is_err());
    let nul = after.files.iter().find(|f| f.path == "NUL").unwrap().clone();
    assert!(review::load(dir, &Source::File(nul.clone()), false).is_err());
    assert!(execute(&after, &Op::Stage(Some(nul))).is_err());
    let index = git(dir, &["ls-files", "--stage", "-z"]).unwrap();
    let again = execute(&after, &Op::Stage(None)).unwrap();
    assert!(again.full_text().starts_with("Nothing staged."));
    assert_eq!(git(dir, &["ls-files", "--stage", "-z"]).unwrap(), index);
    for name in devices {
        fs::remove_file(root.join(name)).unwrap();
    }
}

#[test]
fn stage_all_treats_device_names_as_ordinary_files_outside_windows() {
    let temp = fresh();
    let root = temp.path().canonicalize().unwrap();
    fs::write(root.join("NuL.txt"), "device").unwrap();
    fs::write(root.join("null.txt"), "valid").unwrap();
    let notice = execute(&scan(temp.path(), true).unwrap(), &Op::Stage(None)).unwrap();
    let after = scan(temp.path(), true).unwrap();
    if cfg!(windows) {
        assert!(matches!(&notice, Notice::Skipped { summary, .. } if summary.contains("NuL.txt")));
        assert_eq!(after.staged(), 1);
    } else {
        assert!(matches!(notice, Notice::Success(_)));
        assert_eq!(after.staged(), 2);
    }
    fs::remove_file(root.join("NuL.txt")).unwrap();
}

fn blank_commit() -> Op {
    Op::Commit {
        message: String::new(),
        branch: String::new(),
        push: false,
        pr: false,
    }
}

#[test]
fn large_commit_bounds_the_evidence_and_preserves_commit_actions() {
    let temp = fresh();
    let dir = temp.path();
    for n in 0..80 {
        fs::write(dir.join(format!("item{n:02}.txt")), "one\n".repeat(4000)).unwrap();
    }
    git(dir, &["add", "."]).unwrap();
    git(
        dir,
        &["remote", "add", "origin", "https://github.com/sample/project.git"],
    )
    .unwrap();
    let repo = scan(dir, true).unwrap();
    let op = Op::Commit {
        message: "  ".into(),
        branch: "new-work".into(),
        push: true,
        pr: true,
    };
    let prepared = message::generate(&repo, op, |data| {
        assert_eq!(data["staged_count"], 80);
        assert_eq!(data["status_counts"]["A"], 80);
        let files = data["files"].as_array().unwrap();
        assert_eq!(files.len(), 64);
        assert_eq!(files.iter().filter(|f| f["patch"]["truncated"] == true).count(), 12);
        for f in files {
            assert!(f["patch"]["hunks"].as_str().unwrap_or_default().len() <= 6144);
        }
        Ok(r#"{"message":"Add sample data"}"#.into())
    })
    .unwrap();
    assert!(
        matches!(&prepared, Op::Commit { message, push: true, pr: true, branch } if message == "Add sample data" && branch == "new-work")
    );
    assert_eq!(
        message::generate(&repo, prepared.clone(), |_| panic!("explicit message")).unwrap(),
        prepared
    );
    assert_eq!(scan(dir, true).unwrap().branch, "main");
}

#[test]
fn closing_or_cancelling_discards_pending_drafts() {
    for close in [true, false] {
        let mut panel = Panel::new(Arc::new(|| ()));
        panel.show();
        panel.go(Page::Commit);
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        panel.job = Some(Job {
            cwd: "checkout".into(),
            started: Instant::now(),
            task: Task::Generate(cancel.clone()),
            rx,
        });
        if close {
            panel.close();
        } else {
            panel.back();
        }
        assert!(cancel.load(Ordering::Relaxed));
        assert!(tx.send(Ok(Answer::Draft(blank_commit()))).is_err());
        assert!(!panel.busy() && panel.view.confirm.is_none());
        assert_eq!(panel.open, !close);
    }
}

#[test]
fn message_samples_only_the_index_and_keeps_the_generated_body() {
    let temp = fresh();
    let dir = temp.path();
    fs::write(dir.join("-[x] café.rs"), "fn staged() {}\n").unwrap();
    fs::write(dir.join(".env.local"), "DO_NOT_SEND=1\n").unwrap();
    fs::write(dir.join("auth.json"), "DO_NOT_SEND\n").unwrap();
    fs::write(dir.join("test.lock"), "DO_NOT_SEND\n").unwrap();
    fs::write(dir.join("photo.bin"), b"\0DO_NOT_SEND").unwrap();
    git(dir, &["add", "-f", "--", "."]).unwrap();
    fs::write(dir.join("-[x] café.rs"), "fn unstaged() {}\n").unwrap();
    fs::write(dir.join("private.txt"), "DO_NOT_SEND").unwrap();
    let repo = scan(dir, true).unwrap();
    let commit = message::generate(&repo, blank_commit(), |data| {
        assert_eq!(data["staged_count"], 5);
        assert_eq!(data["status_counts"]["A"], 5);
        assert!(data["rules"].as_str().unwrap().contains("imperative"));
        assert!(data.to_string().contains("+fn staged()"));
        for s in ["DO_NOT_SEND", "unstaged", "private.txt"] {
            assert!(!data.to_string().contains(s), "{s}");
        }
        Ok(r#"{"message":"feat: add a helper\n\nKeep the staged version."}"#.into())
    })
    .unwrap();
    assert!(scan(dir, true).unwrap().head.is_empty());
    execute(&repo, &commit).unwrap();
    assert_eq!(
        git(dir, &["log", "-1", "--format=%B"]).unwrap().trim(),
        "feat: add a helper\n\nKeep the staged version."
    );
    assert_eq!(git(dir, &["show", "HEAD:-[x] café.rs"]).unwrap(), "fn staged() {}\n");
}

#[test]
fn generation_fails_closed_when_the_index_changes_or_the_answer_is_invalid() {
    let temp = repo_with_commit();
    let dir = temp.path();
    fs::write(dir.join("notes.txt"), "update\n").unwrap();
    git(dir, &["add", "notes.txt"]).unwrap();
    let repo = scan(dir, true).unwrap();
    let mut op = blank_commit();
    if let Op::Commit { branch, .. } = &mut op {
        *branch = "feature/test".into();
    }
    assert!(execute(&repo, &op).is_err());
    assert!(message::generate(&repo, op.clone(), |_| Ok("{}".into())).is_err());
    let result = message::generate(&repo, op, |evidence| {
        assert_eq!(evidence["branch"], "feature/test");
        fs::write(dir.join("notes.txt"), "someone else's work\n").unwrap();
        git(dir, &["add", "notes.txt"]).unwrap();
        Ok(r#"{"message":"fix: stale draft"}"#.into())
    });
    assert!(result.unwrap_err().to_string().contains("Staged files changed"));
    let now = scan(dir, true).unwrap();
    assert_eq!(now.head, repo.head);
    assert_eq!(now.branch, "main");
    assert_eq!(now.staged(), 1);
}

#[test]
#[ignore = "Uses a real subscription with synthetic staged data. Run this test alone."]
fn live_subscription_drafts_a_message() {
    let temp = fresh();
    let dir = temp.path();
    fs::write(
        dir.join("greetings.rs"),
        "pub fn greet(name: &str) -> String { format!(\"Hello, {name}!\") }\n",
    )
    .unwrap();
    git(dir, &["add", "greetings.rs"]).unwrap();
    fs::write(
        dir.join(".gitmessage"),
        "Use a one-line imperative subject starting with [demo].",
    )
    .unwrap();
    let proxy = bro_proxy::ProxyHandle::start(bro_proxy::ProxyConfig {
        bind: "127.0.0.1".into(),
        port: 0,
        token: Some(uuid::Uuid::new_v4().to_string()),
    })
    .unwrap();
    let repo = scan(dir, true).unwrap();
    let result = message::generate(&repo, blank_commit(), |data| {
        message::request(&proxy, bro_proxy::LoginFamily::Codex, data)
    });
    assert!(proxy.routes().is_empty());
    let Op::Commit { message, .. } = result.unwrap() else {
        panic!()
    };
    println!("{message}");
    assert!(message.starts_with("[demo]"));
    assert!(scan(dir, true).unwrap().head.is_empty());
}

#[test]
fn blank_submission_uses_the_subscription_proxy_then_waits_for_confirmation() {
    use crate::services::{Avail, ProxyInfo, Services, fallback_settings};
    use bro_proxy::{LoginFamily, PoolLogin, ProxyConfig, ProxyHandle, ProxyOptions};
    use std::io::{BufRead, BufReader, Read, Write};
    crate::testkit::isolate();
    let temp = fresh();
    let dir = temp.path();
    fs::write(dir.join("test.txt"), "example change\n").unwrap();
    git(dir, &["add", "test.txt"]).unwrap();

    // Run the real proxy against a local Claude subscription fixture. The Git
    // panel has no focused Codex login, so this also covers provider selection.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = BufReader::new(&stream);
        let mut len = None;
        for line in reader.by_ref().lines() {
            let line = line.unwrap().to_ascii_lowercase();
            if line.is_empty() {
                break;
            }
            if let Some(n) = line.strip_prefix("content-length:") {
                len = Some(n.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; len.unwrap()];
        reader.read_exact(&mut body).unwrap();
        let response = serde_json::json!({
            "id":"msg_1", "type":"message", "role":"assistant", "model":"claude",
            "content":[{"type":"text","text":r#"{"message":"Add example\n\nSample context."}"#}],
            "stop_reason":"end_turn", "usage":{"input_tokens":4,"output_tokens":3}
        })
        .to_string();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        String::from_utf8(body).unwrap()
    });
    let proxy = ProxyHandle::start_with(
        ProxyConfig {
            bind: "127.0.0.1".into(),
            port: 0,
            token: Some("test-token".into()),
        },
        ProxyOptions {
            anthropic_base_url: base,
            pool_usage_file: Some(dir.join(".git/usage.json")),
            codex_pool_usage_file: Some(dir.join(".git/codex.json")),
            logins: Some(Arc::new(|family| {
                if family == LoginFamily::Claude {
                    vec![PoolLogin {
                        id: "claude:test".into(),
                        dir: "test".into(),
                        account: None,
                    }]
                } else {
                    vec![]
                }
            })),
            claude_token: Some(Arc::new(|_, _| Ok("test".into()))),
            ..Default::default()
        },
    )
    .unwrap();
    let (tx, _rx) = mpsc::channel();
    let svc = Services::without_workers_for_test(fallback_settings(), tx.clone());
    svc.set_proxy(Some(proxy.clone()));
    svc.update(|st| {
        st.proxy.status = Avail::Ready(ProxyInfo {
            base: proxy.base_url(),
            port: proxy.port(),
            token: "test-token".into(),
        })
    });
    let mut app = App::new(
        svc,
        tx,
        crate::app::Opts {
            demo: false,
            fixed_demo: true,
            load_recents: false,
        },
    );
    app.side_focus = false;
    app.cur_project = Some(dir.to_owned());
    let (wake, done) = mpsc::channel();
    let mut panel = Panel::new(Arc::new(move || {
        let _ = wake.send(());
    }));
    panel.cwd = Some(dir.to_owned());
    panel.show();
    panel.accept(scan(dir, true).unwrap(), true);
    panel.go(Page::Commit);
    panel.paste("   ");
    panel.key(KeyEvent::new(KeyCode::Enter, Mods::NONE), &app);
    assert!(panel.generating());
    done.recv_timeout(Duration::from_secs(20)).unwrap();
    panel.update(&mut app, false);
    let Some(Op::Commit { message, .. }) = &panel.view.confirm else {
        panic!("{:?}", panel.view.message)
    };
    assert_eq!(message, "Add example\n\nSample context.");
    assert!(server.join().unwrap().contains("+example change"));
    assert!(proxy.routes().is_empty());
    assert!(scan(dir, true).unwrap().head.is_empty());
    panel.hit(Target::EditMessage, Point::new(0., 0.), &mut app);
    assert_eq!(panel.view.inputs[0].text(), "Add example\n\nSample context.");
    panel.view.inputs[0].select_all();
    panel.paste("Own title");
    panel.key(KeyEvent::new(KeyCode::Enter, Mods::SHIFT), &app);
    panel.paste("\nOwn body");
    panel.submit(&app);
    assert!(matches!(&panel.view.confirm, Some(Op::Commit { message, .. }) if message == "Own title\n\nOwn body"));
    assert!(!panel.generating());
    assert_eq!(proxy.recent(10).len(), 1);
}

#[test]
fn initial_commit_uses_the_index_and_literal_filenames() {
    let temp = fresh();
    let dir = temp.path();
    for path in ["-[1] café.txt", "-1 café.txt"] {
        fs::write(dir.join(path), "one\ntwo\n").unwrap();
    }
    let repo = scan(dir, true).unwrap();
    let file = repo.files.iter().find(|f| f.path.contains('[')).unwrap().clone();
    let new = review::load(dir, &Source::File(file.clone()), false).unwrap();
    assert_eq!(new.added, 2, "{}", new.raw);
    execute(&repo, &Op::Stage(Some(file))).unwrap();
    let repo = scan(dir, true).unwrap();
    assert_eq!(repo.staged(), 1);
    assert_eq!(repo.files[0].added, 2);
    execute(&repo, &Op::Unstage(Some(repo.files[0].clone()))).unwrap();
    assert_eq!(scan(dir, true).unwrap().staged(), 0);
    do_op(dir, Op::Stage(None));
    do_op(
        dir,
        Op::Commit {
            message: "Commit selected".into(),
            branch: String::new(),
            push: false,
            pr: false,
        },
    );
    let clean = scan(dir, true).unwrap();
    assert!(clean.files.is_empty());
    let review = review::load(dir, &Source::Commit(clean.head), false).unwrap();
    assert_eq!(review.added, 4);
}

#[test]
fn staged_and_unstaged_changes_are_distinct_and_stale_commits_stop() {
    let temp = repo_with_commit();
    let dir = temp.path();
    let path = dir.join("notes.txt");
    fs::write(&path, "first\nworld\n").unwrap();
    do_op(dir, Op::Stage(None));
    fs::write(&path, "first\nsecond\n").unwrap();
    let repo = scan(dir, true).unwrap();
    assert_eq!(repo.staged(), 1);
    assert_eq!(repo.files.len(), 2);
    assert_eq!(repo.changed(), 1);
    for f in &repo.files {
        let patch = review::load(dir, &Source::File(f.clone()), false).unwrap();
        assert_eq!(patch.raw.contains("+second"), !f.staged);
    }
    let commit = Op::Commit {
        message: "Stage exactly".into(),
        branch: "feature/partial".into(),
        push: false,
        pr: false,
    };
    execute(&repo, &commit).unwrap();
    let after = scan(dir, true).unwrap();
    assert_eq!(after.branch, "feature/partial");
    assert_eq!(after.staged(), 0);
    assert_eq!(git(dir, &["show", "HEAD:notes.txt"]).unwrap(), "first\nworld\n");
    assert_eq!(fs::read_to_string(&path).unwrap(), "first\nsecond\n");
    execute(&after, &Op::Stage(None)).unwrap();
    let snapshot = scan(dir, true).unwrap();
    fs::write(&path, "agent changed this\n").unwrap();
    git(dir, &["add", "--", "notes.txt"]).unwrap();
    assert!(
        execute(&snapshot, &commit)
            .unwrap_err()
            .to_string()
            .contains("Staged files changed")
    );
    assert_eq!(scan(dir, true).unwrap().head, snapshot.head);
}

#[test]
fn renamed_files_unstage_both_paths_and_discard_rechecks_content() {
    let temp = repo_with_commit();
    let dir = temp.path();
    git(dir, &["mv", "notes.txt", "renamed notes.txt"]).unwrap();
    let repo = scan(dir, true).unwrap();
    assert_eq!(repo.files[0].old.as_deref(), Some("notes.txt"));
    assert_eq!((repo.files[0].added, repo.files[0].removed), (0, 0));
    execute(&repo, &Op::Unstage(Some(repo.files[0].clone()))).unwrap();
    let repo = scan(dir, true).unwrap();
    assert_eq!(repo.staged(), 0);
    let file = repo.files.iter().find(|f| f.kind == 'D').unwrap().clone();
    let patch = review::load(dir, &Source::File(file.clone()), false).unwrap();
    let op = Op::Restore(file, patch.raw);
    fs::write(dir.join("notes.txt"), "unexpected\n").unwrap();
    assert!(execute(&repo, &op).is_err());
    let repo = scan(dir, true).unwrap();
    let file = repo.files.iter().find(|f| f.kind == 'M').unwrap().clone();
    let patch = review::load(dir, &Source::File(file.clone()), false).unwrap();
    execute(&repo, &Op::Restore(file, patch.raw)).unwrap();
    assert_eq!(fs::read_to_string(dir.join("notes.txt")).unwrap(), "hello\nworld\n");
}

#[test]
fn branches_stashes_comparison_and_linked_worktrees() {
    let temp = repo_with_commit();
    let dir = temp.path();
    do_op(dir, Op::Create("feat/demo".into()));
    fs::write(dir.join("another.txt"), "new file\n").unwrap();
    do_op(dir, Op::Stash("save".into()));
    let repo = scan(dir, true).unwrap();
    assert!(repo.files.is_empty());
    let id = repo.stashes[0].0.clone();
    let saved = review::load(dir, &Source::Stash(id.clone()), false).unwrap();
    assert!(saved.raw.contains("new file"));
    execute(&repo, &Op::Apply(id)).unwrap();
    do_op(dir, Op::Stage(None));
    do_op(
        dir,
        Op::Commit {
            message: "Feature".into(),
            branch: "".into(),
            push: false,
            pr: false,
        },
    );
    let compare = review::load(dir, &Source::Compare("refs/heads/main".into()), false).unwrap();
    assert_eq!(compare.added, 1);
    let branch = scan(dir, true)
        .unwrap()
        .branches
        .into_iter()
        .find(|b| b.name == "main")
        .unwrap();
    do_op(dir, Op::Switch(branch));
    let dest = tempfile::tempdir().unwrap();
    let path = dest.path().join("new checkout");
    do_op(
        dir,
        Op::Worktree {
            name: "linked".into(),
            base: "refs/heads/feat/demo".into(),
            path: path.clone(),
        },
    );
    fs::create_dir(path.join("subfolder")).unwrap();
    let linked = scan(&path.join("subfolder"), true).unwrap();
    assert_eq!(linked.branch, "linked");
    assert_eq!(linked.root, path);
    assert!(path.join("another.txt").is_file());
    assert_eq!(scan(dir, true).unwrap().branch, "main");
}

#[test]
fn push_fetch_and_pull_use_a_local_remote_and_respect_divergence() {
    let temp = repo_with_commit();
    let dir = temp.path();
    let server = tempfile::tempdir().unwrap();
    git(server.path(), &["init", "--bare", "--initial-branch=main"]).unwrap();
    let url = server.path().to_str().unwrap();
    git(dir, &["remote", "add", "origin", url]).unwrap();
    do_op(dir, Op::Push { pr: false });
    let other = tempfile::tempdir().unwrap();
    git(other.path(), &["clone", url, "."]).unwrap();
    git(
        other.path(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Remote",
        ],
    )
    .unwrap();
    git(other.path(), &["push"]).unwrap();
    do_op(dir, Op::Fetch);
    let behind = scan(dir, true).unwrap();
    assert_eq!(behind.behind, 1);
    assert!(!behind.can_push());
    execute(&behind, &Op::Pull).unwrap();
    let synced = scan(dir, true).unwrap();
    assert_eq!((synced.ahead, synced.behind), (0, 0));
    assert_eq!(synced.history[0].subject, "Remote");
    do_op(dir, Op::Create("topic".into()));
    do_op(dir, Op::Push { pr: false });
    do_op(other.path(), Op::Fetch);
    let remote = scan(other.path(), true)
        .unwrap()
        .branches
        .into_iter()
        .find(|b| b.name == "origin/topic")
        .unwrap();
    do_op(other.path(), Op::Switch(remote));
    let tracked = scan(other.path(), true).unwrap();
    assert_eq!(tracked.upstream, "origin/topic");
    assert_eq!(tracked.branch, "topic");
    git(dir, &["commit", "--allow-empty", "-m", "Local only"]).unwrap();
    git(
        other.path(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Remote only",
        ],
    )
    .unwrap();
    git(other.path(), &["push"]).unwrap();
    do_op(dir, Op::Fetch);
    let divergent = scan(dir, true).unwrap();
    assert_eq!((divergent.ahead, divergent.behind), (1, 1));
    assert!(!divergent.can_push());
    assert!(execute(&divergent, &Op::Pull).is_err());
    assert_eq!(scan(dir, true).unwrap().head, divergent.head);
}

#[test]
fn conflict_status_and_detached_head_dont_offer_unsafe_shortcuts() {
    let temp = repo_with_commit();
    let dir = temp.path();
    git(dir, &["switch", "--detach"]).unwrap();
    let detached = scan(dir, true).unwrap();
    assert!(detached.detached() && !detached.can_push());
    do_op(dir, Op::Create("topic".into()));
    fs::write(dir.join("notes.txt"), "topic\n").unwrap();
    git(dir, &["commit", "-am", "Topic"]).unwrap();
    git(dir, &["switch", "main"]).unwrap();
    fs::write(dir.join("notes.txt"), "main\n").unwrap();
    git(dir, &["commit", "-am", "Main"]).unwrap();
    assert!(git(dir, &["merge", "topic"]).is_err());
    let conflict = scan(dir, true).unwrap();
    assert!(conflict.conflicts());
    assert_eq!(conflict.files[0].path, "notes.txt");
    assert!(execute(&conflict, &Op::Stage(None)).is_err());
}

#[test]
fn panel_draws_action_targets_for_docked_and_expanded_layouts() {
    use super::super::{
        actions::Action,
        kit::{Anims, Tokens, Ui},
    };
    let temp = repo_with_commit();
    let dir = temp.path();
    fs::write(dir.join("notes.txt"), "hello\ntesting\n").unwrap();
    let repo = scan(dir, true).unwrap();
    let mut panel = Panel::new(Arc::new(|| ()));
    panel.cwd = Some(dir.into());
    panel.show();
    panel.accept(repo, true);
    let theme = crate::theme::get("graphite");
    let tokens = Tokens::from_theme(&theme);
    let mut text = bro_gfx::Text::new(
        crate::fonts::get("jetbrains-mono").unwrap().data,
        crate::fonts::SYMBOLS.data,
        false,
    );
    let mut scene = bro_gfx::Scene::new();
    for (w, h, scale) in [(380., 560., 1.), (520., 700., 1.5), (1150., 820., 1.)] {
        for page in [
            Page::Changes,
            Page::Commit,
            Page::Branches,
            Page::History,
            Page::Compare,
            Page::Actions,
            Page::Worktree,
            Page::PullRequest,
        ] {
            panel.go(page);
            if let Some(s) = &panel.view.selected {
                panel.view.review = Some(review::load(dir, s, false).unwrap());
            }
            let mut anim = Anims::default();
            let mut hits = vec![];
            let screen = Rect::new(0., 0., w, h);
            scene.clear();
            text.begin_frame();
            panel.view.split = scale != 1.;
            let mut ui = Ui {
                scene: &mut scene,
                text: &mut text,
                t: &tokens,
                theme: &theme,
                scale,
                pointer: None,
                pressing: false,
                hits: &mut hits,
                top_layer: 0,
                anim: &mut anim,
                now: Instant::now(),
                time: 0.,
                ticking: false,
                screen,
            };
            panel.draw(&mut ui, screen, true, false);
            let targets: Vec<_> = hits
                .iter()
                .filter_map(|h| match h.action {
                    Action::Git(n) => panel.view.targets.get(n),
                    _ => None,
                })
                .collect();
            assert!(targets.iter().any(|t| matches!(t, Target::Close)));
            assert!(targets.iter().any(|t| matches!(t, Target::Page(Page::Branches))));
            if matches!(page, Page::Changes | Page::Commit) {
                assert!(targets.iter().any(|t| matches!(t, Target::Run(Op::Stage(Some(_))))));
                assert!(targets.iter().any(|t| matches!(t, Target::Split)));
                assert!(panel.view.diff.h > 0.);
            }
            if panel.field_count() > 0 {
                assert!(targets.iter().any(|t| matches!(t, Target::Field(0))));
            }
        }
    }
}

#[test]
fn commit_draft_is_scoped_and_keyboard_shortcut_is_bound() {
    use crate::keymap::{Act, Keymap};
    let k = KeyEvent::new(KeyCode::Char('G'), Mods::CONTROL | Mods::SHIFT);
    assert_eq!(Keymap::default().direct(&k), Some(Act::Git));
    let mut panel = Panel::new(Arc::new(|| ()));
    let mut repo = Repo::default();
    repo.branch = "main".into();
    repo.root = PathBuf::from("one");
    panel.accept(repo.clone(), true);
    panel.go(Page::Commit);
    panel.paste("a local draft");
    panel.go(Page::Changes);
    repo.branch = "another".into();
    panel.accept(repo.clone(), true);
    panel.go(Page::Commit);
    assert!(panel.view.inputs[0].is_blank());
    repo.branch = "main".into();
    panel.accept(repo, true);
    panel.go(Page::Commit);
    assert_eq!(panel.view.inputs[0].text(), "a local draft");
}

#[test]
fn refuses_remote_changes_after_review_and_never_contacts_github_in_a_scan() {
    let temp = repo_with_commit();
    let dir = temp.path();
    git(dir, &["remote", "add", "origin", "git@github.com:sample/project.git"]).unwrap();
    let repo = scan(dir, true).unwrap();
    assert_eq!(repo.github.as_deref(), Some("sample/project"));
    git(
        dir,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com.example.invalid/other/project",
        ],
    )
    .unwrap();
    assert!(scan(dir, true).unwrap().github.is_none());
    // Use a local folder for the safety check on a command capable of pushing.
    git(dir, &["remote", "set-url", "origin", "."]).unwrap();
    let result = execute(&repo, &Op::Push { pr: false }).unwrap_err();
    assert!(result.to_string().contains("remote or upstream changed"));
}

#[test]
fn binary_untracked_files_and_diffs_are_not_presented_as_text() {
    let temp = fresh();
    let dir = temp.path();
    fs::write(dir.join("data.bin"), [0, 0, 1, 0, 42]).unwrap();
    let repo = scan(dir, true).unwrap();
    assert!(repo.files[0].binary);
    let diff = review::load(dir, &Source::File(repo.files[0].clone()), false).unwrap();
    assert!(diff.raw.contains("Binary files"));
    assert_eq!(diff.added, 0);
}
