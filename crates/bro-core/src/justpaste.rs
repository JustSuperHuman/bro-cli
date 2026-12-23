//! JustPaste Smart Paste (part of JustTools; Windows): Ctrl+V in File Explorer saves a copied image
//! as a PNG, downloads copied links and clones copied repository links into the open folder. Copied
//! files keep Explorer's own paste unless JustPaste's copy filters are on. bro reads and switches it
//! through `justpaste --status`, `--enable` / `--disable` and `--startup on|off`; JustPaste keeps
//! its own settings, so bro saves nothing about it.
use crate::justtools::{Installed, exe, quiet};
use anyhow::{Context, bail};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

/// Smart Paste hooks Windows' File Explorer.
pub fn supported() -> bool {
    cfg!(windows)
}

/// What `justpaste --status` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Status {
    /// its tray resident is listening for Ctrl+V
    pub running: bool,
    /// it starts at sign-in
    pub at_sign_in: bool,
    /// paused from its tray menu
    pub paused: bool,
    /// copy filters are on, so JustPaste copies files itself instead of Explorer
    pub filters: bool,
}

impl Status {
    /// Ctrl+V in Explorer goes through it right now.
    pub fn active(&self) -> bool {
        self.running && !self.paused
    }

    /// Quick Install sets up both the current session and the next sign-in.
    /// An interrupted install can leave just the tray process running.
    pub fn installed(&self) -> bool {
        self.running && self.at_sign_in
    }
}

/// A short word for a running Smart Paste: "on", "paused", "on · not at sign-in", "on · copy filters".
pub fn describe(s: &Status) -> &'static str {
    match s {
        _ if !s.running => "off",
        _ if s.paused => "paused",
        _ if s.filters => "on · copy filters",
        _ if !s.at_sign_in => "on · not at sign-in",
        _ => "on",
    }
}

/// What it means for copied files, for the line under bro's setting.
pub fn file_note(s: &Status) -> &'static str {
    if s.filters {
        "copy filters are on: JustPaste copies your files itself (skipping filtered folders) · turn them off in its tray settings to let Windows copy"
    } else {
        "copied files and folders still paste the normal Windows way: Smart Paste only takes images and links"
    }
}

/// Quick Install's step: Smart Paste on now and at sign-in, with the JustTools found here.
/// `say` gets progress lines. Blocking.
pub fn install(mut say: impl FnMut(&str)) -> Result<Status, String> {
    let jt = crate::justtools::installed().ok_or("install JustTools first: JustPaste comes with it")?;
    say("$ justpaste --enable && justpaste --startup on");
    let s = set(&jt, true).map_err(|e| format!("{e:#}"))?;
    if !s.running {
        return Err("Smart Paste didn't start · `justpaste --status` says why".into());
    }
    say("  Smart Paste is on: Ctrl+V in File Explorer saves a copied image as a PNG, downloads copied links and clones copied repos into that folder");
    say(&format!("  {}", file_note(&s)));
    Ok(s)
}

/// `justpaste --status` output. None when it isn't Smart Paste's status.
pub fn parse_status(out: &str) -> Option<Status> {
    let mut status: Option<Status> = None;
    for line in out.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let (key, value) = (key.trim(), value.trim());
        if key == "JustPaste Smart Paste" {
            status = Some(Status { running: value == "running", ..Status::default() });
            continue;
        }
        let Some(s) = status.as_mut() else { continue };
        let yes = value == "true" || value.starts_with("on");
        match key {
            "Start at login" => s.at_sign_in = yes,
            "Paused" => s.paused = yes,
            "Copy filters" => s.filters = yes,
            _ => {}
        }
    }
    status
}

/// This JustTools has JustPaste (2.8.0 on).
pub fn available(jt: &Installed) -> bool {
    jt.bin.join(exe("justpaste")).is_file()
}

/// Capture replies from short-lived controls only. Starting the tray uses `launch`.
fn run(jt: &Installed, args: &[&str]) -> anyhow::Result<String> {
    let out = quiet(&mut Command::new(jt.bin.join(exe("justpaste"))))
        .args(args)
        .output()
        .with_context(|| format!("couldn't run justpaste {}", args.join(" ")))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("{}", if stderr.is_empty() { stdout } else { stderr });
    }
    Ok(stdout)
}

// JustPaste allows five seconds for the tray to become ready. Leave room for a cold start.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);

/// Even with null standard streams, a Windows child can inherit other open handles,
/// including the pipe of a program running Bro. Disable inheritance at creation so
/// neither the launcher nor its long-lived tray can keep the installer open.
/// The arguments are a fixed, already quoted Windows command line.
#[cfg(windows)]
fn launch(program: &std::path::Path, args: &str, timeout: Duration) -> anyhow::Result<ExitStatus> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::ExitStatusExt;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CreateProcessW, GetExitCodeProcess, PROCESS_INFORMATION, STARTUPINFOW,
        TerminateProcess, WaitForSingleObject,
    };

    let path = program.as_os_str();
    let app: Vec<u16> = path.encode_wide().chain([0]).collect();
    let mut line: Vec<u16> = "\"".encode_utf16().chain(path.encode_wide())
        .chain("\" ".encode_utf16()).chain(args.encode_utf16()).chain([0]).collect();
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: app and line are NUL-terminated and live through the call. Windows can
    // modify line. On success each handle is uniquely owned and closed exactly once.
    let process = unsafe {
        if CreateProcessW(
            app.as_ptr(), line.as_mut_ptr(), null(), null(), 0, CREATE_NO_WINDOW,
            null(), null(), &startup, &mut info,
        ) == 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("couldn't start {}", program.display()));
        }
        drop(OwnedHandle::from_raw_handle(info.hThread));
        OwnedHandle::from_raw_handle(info.hProcess)
    };
    let handle = process.as_raw_handle();
    // SAFETY: process owns this handle throughout the wait and exit-code query.
    unsafe {
        match WaitForSingleObject(handle, timeout.as_millis() as u32) {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if GetExitCodeProcess(handle, &mut code) == 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                Ok(ExitStatus::from_raw(code))
            }
            WAIT_TIMEOUT => {
                // Only stop the immediate launcher. The tray belongs to the user.
                TerminateProcess(handle, 1);
                bail!("The JustPaste launcher timed out. Run `justpaste --status` to check Smart Paste.");
            }
            _ => Err(std::io::Error::last_os_error().into()),
        }
    }
}

#[cfg(not(windows))]
fn launch(_: &std::path::Path, _: &str, _: Duration) -> anyhow::Result<ExitStatus> {
    bail!("Smart Paste requires Windows File Explorer.")
}

/// A host whose job object forbids breakaway (some terminals, agent sandboxes) can't start the tray
/// resident itself: `justpaste --enable` refuses rather than start one that dies with the host. WMI
/// starts it outside every job, the way sign-in would.
fn enable_outside_job(jt: &Installed) -> anyhow::Result<()> {
    let line = format!("\"{}\" --enable", jt.bin.join(exe("justpaste")).display()).replace('\'', "''");
    let script = format!("$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{ CommandLine = '{line}' }} -ErrorAction Stop; exit $r.ReturnValue");
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let ps = format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe");
    // Quote the double quotes around the executable for PowerShell's native argument parser.
    let args = format!(r#"-NoProfile -NonInteractive -Command "{}""#, script.replace('"', r#"\""#));
    let status = launch(ps.as_ref(), &args, LAUNCH_TIMEOUT).context("couldn't start JustPaste through PowerShell")?;
    if !status.success() {
        bail!("WMI couldn't start JustPaste ({status})");
    }
    Ok(())
}

/// Smart Paste's state; None when this JustTools has no JustPaste. Blocking: call off the UI thread.
pub fn status(jt: &Installed) -> anyhow::Result<Option<Status>> {
    if !available(jt) {
        return Ok(None);
    }
    let out = run(jt, &["--status"])?;
    parse_status(&out).map(Some).with_context(|| format!("unexpected justpaste --status output: {out}"))
}

/// Turn Smart Paste on now and at sign-in, or off and out of sign-in, then report where it ended up
/// (stopping is asynchronous: an active paste is cancelled first). Blocking.
pub fn set(jt: &Installed, on: bool) -> anyhow::Result<Status> {
    if !available(jt) {
        bail!("this JustTools has no JustPaste · update JustTools first");
    }
    if on {
        let result = launch(&jt.bin.join(exe("justpaste")), "--enable", LAUNCH_TIMEOUT)?;
        if !result.success() {
            enable_outside_job(jt).with_context(|| format!("justpaste --enable failed ({result})"))?;
        }
        run(jt, &["--startup", "on"])?;
    } else {
        run(jt, &["--startup", "off"])?;
        run(jt, &["--disable"])?;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let now = status(jt)?.context("JustPaste disappeared")?;
        if on && now.running && !now.at_sign_in {
            bail!("Smart Paste is running, but Windows didn't save the sign-in setting. Run `justpaste --startup on` to retry.");
        }
        if now.running == on || Instant::now() >= deadline {
            return Ok(now);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_its_status() {
        assert_eq!(parse_status("JustPaste Smart Paste: stopped\nStart at login: false\n"), Some(Status::default()));
        let on = "JustPaste Smart Paste: running\nStart at login: true\nCopy filters: off (Explorer copies files)\n\
                  Paused: false\nBusy: false\nLast Explorer paste: native file paste: copy filters are off\nLast notification: Saved Image.png";
        assert_eq!(parse_status(on), Some(Status { running: true, at_sign_in: true, paused: false, filters: false }));
        assert!(parse_status(on).unwrap().active());
        let filtered = "JustPaste Smart Paste: running\r\nStart at login: false\r\nCopy filters: on (JustPaste copies files)\r\nPaused: true\r\n";
        let s = parse_status(filtered).unwrap();
        assert!(s.filters && s.paused && !s.at_sign_in && !s.active());
        assert_eq!(describe(&s), "paused");
        assert_eq!(describe(&Status { paused: false, ..s }), "on · copy filters");
        assert_eq!(describe(&parse_status(on).unwrap()), "on");
        assert_eq!(describe(&Status::default()), "off");
        assert!(file_note(&s).contains("JustPaste copies") && file_note(&Status::default()).contains("normal Windows way"));
        assert_eq!(parse_status("just 2.8.0"), None);
        assert_eq!(parse_status(""), None);
    }

    #[test]
    fn interrupted_install_can_resume_without_unpausing_smart_paste() {
        let running = Status { running: true, ..Status::default() };
        assert!(!running.installed());
        assert!(!Status { at_sign_in: true, ..Status::default() }.installed());
        assert!(Status { at_sign_in: true, paused: true, ..running }.installed());
    }

    #[cfg(windows)]
    fn helper(dir: &std::path::Path, role: &str) -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "justpaste::tests::launcher_helper", "--ignored", "--nocapture"])
            .env("BRO_JUSTPASTE_TEST_DIR", dir)
            .env("BRO_JUSTPASTE_TEST_ROLE", role);
        cmd
    }

    // Run copies of the test binary so no test touches Explorer or sign-in settings.
    #[cfg(windows)]
    #[test]
    #[ignore = "helper for the JustPaste launcher tests"]
    fn launcher_helper() {
        use std::process::Stdio;
        if std::env::args_os().last().is_some_and(|arg| arg == "stuck") {
            std::thread::sleep(Duration::from_secs(8));
            return;
        }
        let Some(dir) = std::env::var_os("BRO_JUSTPASTE_TEST_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let deadline = Instant::now() + Duration::from_secs(8);
        match std::env::var("BRO_JUSTPASTE_TEST_ROLE").unwrap().as_str() {
            "launcher" => {
                // Like JustPaste, return once the long-lived process has started.
                let _tray = quiet(&mut helper(&dir, "tray"))
                    .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
                while !dir.join("ready").exists() {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            "tray" => {
                std::fs::write(dir.join("ready"), []).unwrap();
                while !dir.join("stop").exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                std::fs::write(dir.join("exited"), []).unwrap();
            }
            _ => panic!("unexpected helper role"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn installer_continues_while_the_tray_is_alive() {
        // The parent captures Bro's output, as a scripted installer would. This
        // exercises both Bro waiting for JustPaste and the caller waiting for Bro.
        if std::env::var_os("BRO_JUSTPASTE_TEST_DIR").is_some() {
            let args = "--exact justpaste::tests::launcher_helper --ignored --nocapture";
            let status = launch(&std::env::current_exe().unwrap(), args, LAUNCH_TIMEOUT).unwrap();
            assert!(status.success());
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let result = quiet(&mut Command::new(std::env::current_exe().unwrap()))
            .args(["--exact", "justpaste::tests::installer_continues_while_the_tray_is_alive", "--nocapture"])
            .env("BRO_JUSTPASTE_TEST_DIR", dir)
            .env("BRO_JUSTPASTE_TEST_ROLE", "launcher")
            .output().unwrap();
        let alive = dir.join("ready").exists() && !dir.join("exited").exists();
        std::fs::write(dir.join("stop"), []).unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        assert!(alive, "installer waited for the tray to exit");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !dir.join("exited").exists() {
            assert!(Instant::now() < deadline, "tray didn't receive the stop signal");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_stuck_launcher_times_out() {
        let args = "--exact justpaste::tests::launcher_helper --ignored --nocapture stuck";
        let err = launch(&std::env::current_exe().unwrap(), args, Duration::from_millis(250)).unwrap_err();
        assert!(err.to_string().contains("timed out"));
    }

    /// Switches this machine's real Smart Paste off and back on (leaving it on): `cargo test -p bro-core
    /// justpaste -- --ignored`.
    #[test]
    #[ignore = "switches the real Smart Paste of the JustTools installed here"]
    fn switches_the_installed_smart_paste_off_and_on() {
        let jt = crate::justtools::installed().expect("JustTools is installed");
        assert!(!set(&jt, false).unwrap().running);
        let on = set(&jt, true).unwrap();
        assert!(on.running && on.at_sign_in, "{on:?}");
    }

    #[test]
    fn a_justtools_without_justpaste_has_no_status() {
        let dir = tempfile::tempdir().unwrap();
        let jt = Installed { bin: dir.path().to_path_buf(), version: Some("2.7.0".into()) };
        assert!(!available(&jt));
        assert_eq!(status(&jt).unwrap(), None);
        assert!(set(&jt, true).unwrap_err().to_string().contains("update JustTools"));
    }
}
