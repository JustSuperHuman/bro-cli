//! Opening the window again when it crashes. The sessions live in the session server, so a crash only takes the
//! window, but nothing brought it back, and the background bro (phone bridge, auto-resume, watchdogs) is started
//! by a window that quits, so it wasn't running either.
//!
//! Once its first frame is up the window starts a keeper ([`start`]): `bro gui <folder> --keep <pid>`, a copy of
//! bro with nothing in it that waits for that process to end ([`keep`]).
//!
//! - Ended in good order, or by someone (Task Manager, Stop-Process): the keeper goes too.
//! - Crashed: it's written down (`~/.bro/v2-window-crashes.json` and a line in `v2-panic.log`) and the window is
//!   opened again, telling you so. That window starts its own keeper.
//! - Crashed for the third time in ten minutes: the window stays closed, the background bro takes the sessions,
//!   and a message box says so.
//!
//! Windows only: elsewhere a process can't read how another one ended unless it started it.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// This many crashes within [`LOOP_SECS`] and the window stays closed.
const LOOP_CRASHES: usize = 3;
const LOOP_SECS: i64 = 10 * 60;
/// Crashes remembered in the file.
const REMEMBER: usize = 50;

/// The window to open again: its folder, and whether it only watches (`--view`). Unset: nothing keeps this window.
static KEPT: OnceLock<(PathBuf, bool)> = OnceLock::new();
/// How the window this one replaces ended (`--reopened`).
static REOPENED: OnceLock<String> = OnceLock::new();

/// Take `--keep <pid>` (this process is a keeper) and `--reopened <exit>` (this window replaces one that crashed)
/// off the command line.
pub fn take_flags(args: &mut Vec<String>) -> Option<u32> {
    let mut take = |flag: &str| {
        let i = args.iter().position(|a| a == flag)?;
        args.remove(i);
        (i < args.len()).then(|| args.remove(i))
    };
    if let Some(exit) = take("--reopened") {
        let _ = REOPENED.set(exit);
    }
    take("--keep")?.parse().ok()
}

/// How the window this one replaces ended, when it crashed.
pub fn reopened() -> Option<&'static str> {
    REOPENED.get().map(String::as_str)
}

/// Have this window opened again in `dir` if it crashes. (Not the demo, nor a `--new` one: its sessions are its
/// own and end with it.)
pub fn install(dir: &Path, viewer: bool) {
    let _ = KEPT.set((dir.to_path_buf(), viewer));
}

/// The window is on screen: start its keeper. True the first time (it's called every frame).
pub fn start() -> bool {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) {
        return false;
    }
    #[cfg(windows)]
    if let Some((dir, viewer)) = KEPT.get() {
        // off the window's thread: starting a process can take a while on a busy machine
        std::thread::spawn(move || {
            let Ok(exe) = std::env::current_exe() else { return };
            let (dir, pid) = (dir.to_string_lossy(), std::process::id().to_string());
            let mut args = vec!["gui", &*dir, "--keep", &*pid];
            if *viewer {
                args.push("--view");
            }
            let _ = bro_host::client::spawn_detached(&exe, &args, &crate::util::bro_dir());
        });
    }
    true
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Crashes {
    #[serde(default)]
    crashes: Vec<Crash>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Crash {
    /// Unix seconds
    at: i64,
    /// "exit code 0xC0000005"
    exit: String,
    /// how long the window had been open, in seconds
    #[serde(default)]
    open_secs: i64,
}

/// Write `crash` down in `file`. Whether to open the window again: not when it keeps crashing.
fn note(file: &Path, crash: Crash) -> bool {
    let mut all: Crashes = std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let now = crash.at;
    all.crashes.push(crash);
    let extra = all.crashes.len().saturating_sub(REMEMBER);
    all.crashes.drain(..extra);
    let recent = all.crashes.iter().filter(|c| (0..LOOP_SECS).contains(&(now - c.at))).count();
    if let Ok(json) = serde_json::to_vec_pretty(&all) {
        let _ = crate::util::atomic_write(file, &json);
    }
    recent < LOOP_CRASHES
}

/// `bro gui <folder> --keep <pid>`: wait for the window `pid` to end, and open it again if it crashed.
#[cfg(windows)]
pub fn keep(pid: u32, dir: Option<PathBuf>) -> anyhow::Result<()> {
    let opened = crate::util::now_secs();
    let Some(exit) = exit_of(pid).and_then(crashed) else { return Ok(()) };
    let now = crate::util::now_secs();
    let again = note(&crate::util::bro_dir().join("v2-window-crashes.json"), Crash { at: now, exit: exit.clone(), open_secs: now - opened });
    let next = if again { "opening it again" } else { "it keeps crashing: leaving it closed" };
    crate::services::guard::log(&format!("{now} [crash] the window ended with {exit} after {} s, {next}", now - opened));
    let viewer = crate::services::host::role() == bro_host::Role::Viewer;
    if !again {
        // the sessions carry on with the background bro, as when the window quits (it checks the settings itself)
        if !viewer && let Ok(exe) = std::env::current_exe() {
            let _ = bro_host::client::spawn_detached(&exe, &["background"], &crate::util::bro_dir());
        }
        super::startup::message(&format!(
            "bro has crashed {LOOP_CRASHES} times in the last {} minutes ({exit}), so its window is staying closed.\n\nSessions that were running in the session server still are. Open bro to go back to them.",
            LOOP_SECS / 60
        ));
        return Ok(());
    }
    // someone was quicker and opened bro themselves
    if !viewer && crate::instance::running() {
        return Ok(());
    }
    let _ = REOPENED.set(exit);
    super::launch(super::Flag::default(), false, false, dir)
}

#[cfg(not(windows))]
pub fn keep(_pid: u32, _dir: Option<PathBuf>) -> anyhow::Result<()> {
    Ok(())
}

/// Wait for process `pid` to end; its exit code (None: it's gone already, or isn't ours to watch).
#[cfg(windows)]
fn exit_of(pid: u32) -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: the handle is checked, only used while open, and closed once.
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut code = 0;
        let ended = WaitForSingleObject(h, INFINITE) == WAIT_OBJECT_0 && GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ended.then_some(code)
    }
}

/// How a window that crashed ended, said for people; None when it was closed, or ended by someone.
#[cfg(windows)]
fn crashed(code: u32) -> Option<String> {
    // a panic on the window's thread unwinds out of main
    const PANIC: u32 = 101;
    if code == PANIC { Some("a panic".into()) } else { super::startup::crash_code(code) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(at: i64) -> Crash {
        Crash { at, exit: "exit code 0xC0000005".into(), open_secs: 60 }
    }

    #[test]
    fn a_window_that_keeps_crashing_stays_closed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("v2-window-crashes.json");
        assert!(note(&file, at(1_000)));
        assert!(note(&file, at(1_100)));
        assert!(!note(&file, at(1_200)), "the third within ten minutes");
        assert!(note(&file, at(1_100 + LOOP_SECS)), "the first two are long past");
        // a clock set back counts nothing from the future
        assert!(note(&file, at(500)));
        // a file that can't be read starts over
        std::fs::write(&file, b"\0\0\0").unwrap();
        assert!(note(&file, at(1_200)));
        for i in 0..80 {
            note(&file, at(10_000 + i));
        }
        let all: Crashes = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(all.crashes.len(), REMEMBER);
        assert_eq!(all.crashes.last(), Some(&at(10_079)));
    }

    #[test]
    fn the_flags_come_off_the_command_line() {
        let mut args: Vec<String> = ["F:\\x", "--keep", "4242", "--view"].map(String::from).into();
        assert_eq!(take_flags(&mut args), Some(4242));
        assert_eq!(args, ["F:\\x", "--view"]);
        assert_eq!(take_flags(&mut args), None);
        let mut args: Vec<String> = ["--keep".to_string()].into();
        assert_eq!(take_flags(&mut args), None);
        assert!(args.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn a_crash_is_told_from_a_close_and_a_kill() {
        // the four crashes of 2026-12-27
        assert_eq!(crashed(0xC000_0005).as_deref(), Some("exit code 0xC0000005"));
        assert_eq!(crashed(0xC000_0409).as_deref(), Some("exit code 0xC0000409"));
        assert_eq!(crashed(0xC000_0374).as_deref(), Some("exit code 0xC0000374"), "a corrupted heap");
        assert_eq!(crashed(101).as_deref(), Some("a panic"));
        for closed in [0, 1, 0xFFFF_FFFF, 0xC000_013A, 0x4001_0004] {
            assert_eq!(crashed(closed), None, "0x{closed:08X} isn't a crash");
        }
    }

    #[cfg(windows)]
    #[test]
    fn it_reads_how_another_process_ended() {
        let mut child = std::process::Command::new("cmd").args(["/c", &format!("ping -n 2 127.0.0.1 >nul & exit {}", 0xC000_0005_u32 as i32)]).spawn().unwrap();
        assert_eq!(exit_of(child.id()), Some(0xC000_0005));
        child.wait().unwrap();
    }
}
