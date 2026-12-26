//! Signing a profile in through the browser with no terminal: runs the agent's own sign-in command
//! (`claude auth login`, `codex login`, `bro gemini login`) hidden, finds the link it prints, takes the code
//! a page gave when it needs one, and says how it ended.
//!
//! Claude Code opens the browser with `$BROWSER` when that is set. bro names itself there ([`relay`]), so it gets
//! the link that finishes by itself (its redirect comes back to this computer) and opens it. The link Claude Code
//! prints is a different one: it ends on a page with a code to paste.
use crate::launch::CommandSpec;
use crate::proc_tree::ProcessTree;
use parking_lot::Mutex;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Where bro, started as the browser, writes the link it was given.
pub const LINK_FILE_ENV: &str = "BRO_SIGN_IN_LINK";
/// How long the link may take to reach [`relay`] after the command printed its own.
const RELAY_WAIT: Duration = Duration::from_secs(4);
/// Give up on a sign-in nobody finishes.
const LIMIT: Duration = Duration::from_secs(20 * 60);
const EVERY: Duration = Duration::from_millis(80);
/// Output kept for finding the link and the reason it failed.
const KEEP: usize = 64 * 1024;

/// A sign-in page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    /// The page ends with a code to paste back; otherwise it finishes by itself.
    pub gives_code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    SignedIn,
    Cancelled,
    /// Why, in the command's own words.
    Failed(String),
}

/// One sign-in to run.
pub struct Run<'a> {
    pub command: CommandSpec,
    /// bro's own program, to receive the link in the browser's place. None: the command opens the browser itself.
    pub browser: Option<PathBuf>,
    pub cancelled: &'a dyn Fn() -> bool,
    /// A code the user pasted, once.
    pub code: &'a dyn Fn() -> Option<String>,
    /// The sign-in page, and whether it still has to be opened.
    pub link: &'a mut dyn FnMut(Link, bool),
}

/// At bro's start: when Claude Code started it as the browser, hand the link over. True: that was all.
pub fn relay(args: &[String]) -> bool {
    let Some(file) = std::env::var_os(LINK_FILE_ENV).filter(|f| !f.is_empty()) else { return false };
    let Some(url) = args.iter().map(|a| a.trim_matches('"')).find(|a| a.starts_with("https://")) else { return false };
    let _ = crate::util::atomic_write(&PathBuf::from(file), url.as_bytes());
    true
}

fn hidden(spec: &CommandSpec) -> Command {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args).current_dir(&spec.cwd).env("NO_COLOR", "1");
    for k in &spec.env_remove {
        cmd.env_remove(k);
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    cmd
}

/// Whether the installed agent knows this command: an older Claude Code has no `auth login`, and would take the
/// words as a prompt.
pub fn supported(spec: &CommandSpec) -> bool {
    let mut cmd = hidden(spec);
    cmd.arg("--help").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok((mut child, mut tree)) = ProcessTree::spawn(&mut cmd) else { return false };
    let Some(mut out) = child.stdout.take() else { return false };
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = out.read_to_string(&mut text);
        text
    });
    let start = Instant::now();
    while matches!(child.try_wait(), Ok(None)) && start.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(EVERY);
    }
    tree.terminate();
    let _ = child.kill();
    let _ = child.wait();
    reader.join().is_ok_and(|text| text.contains(&spec.args.iter().rev().take(2).rev().cloned().collect::<Vec<_>>().join(" ")))
}

/// Run the sign-in until it ends, the caller cancels it, or nobody finishes it. Blocking.
pub fn run(run: Run) -> Ended {
    let relayed = run.browser.as_ref().map(|_| std::env::temp_dir().join(format!("bro-sign-in-{}-{:08x}.txt", std::process::id(), rand::random::<u32>())));
    let ended = run_with(run, relayed.as_ref());
    if let Some(file) = relayed {
        let _ = std::fs::remove_file(file);
    }
    ended
}

fn run_with(run: Run, relayed: Option<&PathBuf>) -> Ended {
    let mut cmd = hidden(&run.command);
    if let (Some(bro), Some(file)) = (&run.browser, relayed) {
        cmd.env("BROWSER", bro).env(LINK_FILE_ENV, file);
    }
    // only Claude Code reads anything here (the code)
    cmd.stdin(if run.browser.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let (mut child, mut tree) = match ProcessTree::spawn(&mut cmd) {
        Ok(started) => started,
        Err(e) => return Ended::Failed(format!("Couldn't start {}: {e}", run.command.program)),
    };
    let mut stdin = child.stdin.take();
    let (out, err) = (Arc::new(Mutex::new(String::new())), Arc::new(Mutex::new(String::new())));
    let mut readers = vec![];
    if let Some(from) = child.stdout.take() {
        readers.push(collect(from, out.clone()));
    }
    if let Some(from) = child.stderr.take() {
        readers.push(collect(from, err.clone()));
    }
    let start = Instant::now();
    let mut shown = false;
    let mut printed: Option<Instant> = None;
    let ok = loop {
        if (run.cancelled)() {
            tree.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Ended::Cancelled;
        }
        if !shown {
            if let Some(url) = relayed.and_then(|f| std::fs::read_to_string(f).ok()).filter(|u| !u.is_empty()) {
                (run.link)(Link { url, gives_code: false }, true);
                shown = true;
            } else if let Some(url) = printed_link(&out.lock()).or_else(|| printed_link(&err.lock())) {
                if run.browser.is_none() {
                    (run.link)(Link { url, gives_code: false }, false);
                    shown = true;
                } else if printed.get_or_insert_with(Instant::now).elapsed() >= RELAY_WAIT {
                    // it didn't ask bro to open anything: it opened the browser itself, or couldn't
                    (run.link)(Link { url, gives_code: true }, false);
                    shown = true;
                }
            }
        }
        if let Some(code) = (run.code)()
            && let Some(to) = &mut stdin
        {
            let _ = to.write_all(format!("{}\n", code.trim()).as_bytes()).and_then(|_| to.flush());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if start.elapsed() < LIMIT => std::thread::sleep(EVERY),
            _ => {
                tree.terminate();
                let _ = child.kill();
                let _ = child.wait();
                return Ended::Failed("Nobody finished the sign-in, so it was stopped.".into());
            }
        }
    };
    tree.terminate();
    for r in readers {
        let _ = r.join();
    }
    if ok { Ended::SignedIn } else { Ended::Failed(reason(&out.lock(), &err.lock())) }
}

/// Read a pipe into `into` as it arrives (the prompt for a code ends without a line break).
fn collect(mut from: impl Read + Send + 'static, into: Arc<Mutex<String>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut text = into.lock();
            if text.len() < KEEP {
                text.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        }
    })
}

/// The sign-in page in what a command printed: its first https link, once all of it has arrived. (Codex also
/// names its own `http://localhost` server.)
fn printed_link(text: &str) -> Option<String> {
    let rest = &text[text.find("https://")?..];
    let end = rest.find(char::is_whitespace)?;
    Some(rest[..end].to_string())
}

/// Without terminal colours.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        }
    }
    out
}

/// The last thing a command said before it failed, without the "couldn't log in" it starts with.
pub fn reason(out: &str, err: &str) -> String {
    let last = |text: &str| plain(text).lines().map(str::trim).rfind(|l| !l.is_empty()).map(str::to_string);
    let Some(line) = last(err).or_else(|| last(out)) else { return "It stopped without saying why.".into() };
    let line = ["Couldn't log in:", "Login failed:", "Error logging in:", "bro gemini login:", "bro:", "Error:", "error:"]
        .iter()
        .find_map(|p| line.strip_prefix(p))
        .unwrap_or(&line)
        .trim()
        .to_string();
    let mut chars = line.chars();
    let mut text: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    if text.chars().count() > 240 {
        text = text.chars().take(239).chain(['…']).collect();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// A stand-in for `claude auth login`: prints its link, then takes a code.
    fn fake(dir: &std::path::Path) -> CommandSpec {
        #[cfg(windows)]
        let (file, text) = (
            "login.cmd",
            "@echo off\r\necho If the browser didn't open, visit:\r\necho https://example.com/auth?x=1\r\nset /p code=Paste code here if prompted: \r\nif \"%code%\"==\"good\" exit /b 0\r\necho Couldn't log in: that code wasn't accepted. 1>&2\r\nexit /b 1\r\n",
        );
        #[cfg(not(windows))]
        let (file, text) = (
            "login.sh",
            "echo \"If the browser didn't open, visit:\"\necho 'https://example.com/auth?x=1'\nprintf 'Paste code here if prompted: '\nread code\n[ \"$code\" = good ] && exit 0\necho \"Couldn't log in: that code wasn't accepted.\" >&2\nexit 1\n",
        );
        let path = dir.join(file);
        std::fs::write(&path, text).unwrap();
        let path = path.to_string_lossy().into_owned();
        let (program, args) = if cfg!(windows) { ("cmd.exe", vec!["/c".to_string(), path]) } else { ("sh", vec![path]) };
        CommandSpec { program: program.into(), args, cwd: dir.to_path_buf(), ..Default::default() }
    }

    fn sign_in(code: &str) -> (Ended, Vec<(Link, bool)>) {
        let dir = tempfile::tempdir().unwrap();
        let links = RefCell::new(vec![]);
        let sent = Cell::new(false);
        let ended = run(Run {
            command: fake(dir.path()),
            // named, but this stand-in never starts it: the printed link is what there is
            browser: Some("bro".into()),
            cancelled: &|| false,
            code: &|| (!links.borrow().is_empty() && !sent.replace(true)).then(|| format!(" {code} ")),
            link: &mut |l, open| links.borrow_mut().push((l, open)),
        });
        (ended, links.into_inner())
    }

    #[test]
    fn takes_a_code_and_says_why_one_is_refused() {
        let (good, bad) = std::thread::scope(|s| {
            let good = s.spawn(|| sign_in("good"));
            let bad = s.spawn(|| sign_in("nope"));
            (good.join().unwrap(), bad.join().unwrap())
        });
        let link = Link { url: "https://example.com/auth?x=1".into(), gives_code: true };
        assert_eq!(good, (Ended::SignedIn, vec![(link.clone(), false)]));
        assert_eq!(bad, (Ended::Failed("That code wasn't accepted.".into()), vec![(link, false)]));
    }

    #[test]
    fn cancelling_ends_it() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Cell::new(false);
        let ended = run(Run { command: fake(dir.path()), browser: None, cancelled: &|| seen.get(), code: &|| None, link: &mut |l, _| seen.set(!l.gives_code) });
        // with nothing to read, the stand-in may refuse the empty code before the cancel is seen
        assert!(matches!(ended, Ended::Cancelled | Ended::Failed(_)));
        assert!(seen.get(), "the link showed first");
    }

    #[test]
    fn finds_the_link_codex_prints() {
        let said = "Starting local login server on http://localhost:1455.\nIf your browser did not open, navigate to this URL to authenticate:\n\nhttps://auth.openai.com/oauth/authorize?response_type=code&state=abc";
        assert_eq!(printed_link(said), None, "still arriving");
        assert_eq!(printed_link(&format!("{said}\n\nOn a remote machine?")).as_deref(), Some("https://auth.openai.com/oauth/authorize?response_type=code&state=abc"));
    }

    #[test]
    fn reasons_read_well() {
        assert_eq!(reason("", "WARNING: x\nError logging in: port 1455 is in use\n\n"), "Port 1455 is in use");
        assert_eq!(reason("\u{1b}[31mLogin failed: no network\u{1b}[0m\n", ""), "No network");
        assert_eq!(reason("", ""), "It stopped without saying why.");
    }

    /// The real Claude Code, up to the page opening (nothing opens: the link is only collected). Needs it installed:
    /// `BRO_TEST_BRO=<bro.exe> cargo test -p bro-core sign_in::tests::real_claude -- --ignored --nocapture`
    #[test]
    #[ignore = "runs the installed Claude Code"]
    fn real_claude() {
        let dir = tempfile::tempdir().unwrap();
        let p = crate::profiles::describe(crate::profiles::ProfileKind::ClaudeAccount, "t", dir.path().to_path_buf());
        let command = crate::profiles::sign_in_command(&p);
        assert!(supported(&command));
        let got = RefCell::new(None);
        let ended = run(Run {
            command,
            browser: std::env::var_os("BRO_TEST_BRO").map(PathBuf::from),
            cancelled: &|| got.borrow().is_some(),
            code: &|| None,
            link: &mut |l, open| *got.borrow_mut() = Some((l, open)),
        });
        let (link, open) = got.into_inner().unwrap();
        println!("{ended:?} open={open} code={} {}", link.gives_code, &link.url[..60]);
        assert!(ended == Ended::Cancelled && open && !link.gives_code && link.url.contains("localhost"));
    }
}
