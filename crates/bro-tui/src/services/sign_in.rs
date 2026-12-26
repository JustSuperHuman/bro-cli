//! Signing a profile in while its page stays open: makes the profile, installs its agent when it's missing, runs
//! the sign-in behind the page ([`bro_core::sign_in`]) and reads the account that came back. The page watches
//! [`SignIn::phase`]; dropping the [`SignIn`] stops it, and a profile made for a sign-in that didn't finish goes
//! with it.

use super::{Services, guard, guard_res, workers};
use crate::pane::Waker;
use bro_core::Harness;
use bro_core::launch::CommandSpec;
use bro_core::profiles::{self, Profile, ProfileKind};
use bro_core::sign_in::{self, Ended, Link, Run};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whose sign-in.
#[derive(Clone, Debug)]
pub enum Who {
    /// A new profile of this kind and name.
    New(ProfileKind, String),
    /// A profile that's there: signed out, or changing account.
    Again(Box<Profile>),
    /// The Google AI plan (there is one).
    Google,
}

impl Who {
    /// The id it signs in ("claude:work").
    pub fn id(&self) -> String {
        match self {
            Who::New(ProfileKind::CodexProfile, name) => format!("codex:{name}"),
            Who::New(_, name) => format!("claude:{name}"),
            Who::Again(p) => p.id.clone(),
            Who::Google => "gemini-sub:local".into(),
        }
    }

    /// The agent it signs in to (None: Google, which bro signs in to by itself).
    pub fn harness(&self) -> Option<Harness> {
        match self {
            Who::New(ProfileKind::CodexProfile, _) => Some(Harness::Codex),
            Who::New(..) => Some(Harness::Claude),
            Who::Again(p) if p.is_gemini() => None,
            Who::Again(p) => Some(if p.is_codex() { Harness::Codex } else { Harness::Claude }),
            Who::Google => None,
        }
    }
}

/// How far a sign-in has got.
#[derive(Clone, Debug)]
pub enum Phase {
    Starting,
    Installing(Harness),
    /// The page is open: waiting for the person.
    Browser(Link),
    /// Signed in, reading the account.
    Checking,
    /// `same_as`: another profile already on that account.
    Done { profile: Box<Profile>, same_as: Option<String> },
    Failed(String),
}

struct Shared {
    phase: Mutex<Phase>,
    code: Mutex<Option<String>>,
    cancelled: AtomicBool,
}

/// A sign-in under way.
pub struct SignIn(Arc<Shared>);

impl SignIn {
    fn new(phase: Phase) -> SignIn {
        SignIn(Arc::new(Shared { phase: Mutex::new(phase), code: Mutex::new(None), cancelled: AtomicBool::new(false) }))
    }

    pub fn phase(&self) -> Phase {
        self.0.phase.lock().clone()
    }

    /// The code the page gave.
    pub fn send_code(&self, code: String) {
        *self.0.code.lock() = Some(code);
    }

    /// Tests stand in for the worker.
    #[cfg(test)]
    pub fn set(&self, phase: Phase) {
        *self.0.phase.lock() = phase;
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        self.0.cancelled.store(true, Ordering::SeqCst);
    }
}

/// The working side of a [`SignIn`].
struct Job {
    svc: Services,
    shared: Arc<Shared>,
    waker: Waker,
}

impl Job {
    fn say(&self, phase: Phase) {
        *self.shared.phase.lock() = phase;
        self.waker.wake();
    }

    fn cancelled(&self) -> bool {
        self.shared.cancelled.load(Ordering::SeqCst)
    }

    /// Run `command` behind the page until it ends.
    fn run(&self, command: CommandSpec, browser: Option<PathBuf>) -> Ended {
        sign_in::run(Run {
            command,
            browser,
            cancelled: &|| self.cancelled(),
            code: &|| self.shared.code.lock().take(),
            link: &mut |link, open| {
                if open {
                    open_page(&link.url);
                }
                self.say(Phase::Browser(link));
            },
        })
    }

    fn work(&self, who: Who) -> Result<Option<Profile>, String> {
        // the profile first: its folder is where the agent keeps the sign-in
        let made = matches!(who, Who::New(..));
        let profile = match &who {
            Who::New(kind, name) => guard_res("profiles::create", || profiles::create(*kind, name))?,
            Who::Again(p) => (**p).clone(),
            Who::Google => profiles::describe(ProfileKind::GeminiSubscription, "local", profiles::dir_for(ProfileKind::GeminiSubscription, "local")),
        };
        let ended = self.sign_in(&who, &profile);
        let now = profiles::describe(profile.kind, &profile.name, profile.dir.clone());
        if made && !matches!(ended, Ok(true)) && !now.authenticated {
            // nobody signed in to it: as if it was never added
            let _ = guard_res("profiles::remove", || profiles::remove(&profile.id));
        }
        if !ended? {
            return Ok(None);
        }
        if profile.kind == ProfileKind::ClaudeAccount {
            profiles::skip_first_run(&profile.dir);
        }
        Ok(Some(now))
    }

    /// True once signed in, false when cancelled.
    fn sign_in(&self, who: &Who, profile: &Profile) -> Result<bool, String> {
        let bro = std::env::current_exe().map_err(|e| format!("Bro couldn't find its own program: {e}"))?;
        let own = |args: &[&str]| CommandSpec {
            program: bro.to_string_lossy().into_owned(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: bro_core::util::home_dir(),
            ..Default::default()
        };
        let (mut command, browser) = match who.harness() {
            None => (own(&["gemini", "login"]), None),
            Some(harness) => {
                if bro_core::agent_install::installed(harness).is_none() {
                    self.say(Phase::Installing(harness));
                    match self.run(own(&["install", harness.label()]), None) {
                        Ended::SignedIn => {}
                        Ended::Cancelled => return Ok(false),
                        Ended::Failed(why) => return Err(format!("{} couldn't be installed. {why}", bro_core::agent_install::display_name(harness))),
                    }
                    self.say(Phase::Starting);
                }
                let command = profiles::sign_in_command(profile);
                if harness == Harness::Claude && !sign_in::supported(&command) {
                    return Err("This version of Claude Code is too old to sign in from here. Update it, or use a terminal.".into());
                }
                (command, (harness == Harness::Claude).then_some(bro))
            }
        };
        // a bro started by a Claude session must not hand that session on
        command.env_remove.extend(crate::panes::term::CLAUDE_SESSION_ENV.iter().chain(&["CLAUDE_CODE_OAUTH_TOKEN"]).map(|k| k.to_string()));
        match self.run(command, browser) {
            Ended::SignedIn => {
                self.say(Phase::Checking);
                Ok(true)
            }
            Ended::Cancelled => Ok(false),
            Ended::Failed(why) => Err(why),
        }
    }

    /// The demo's: nothing opens and nobody signs in, but every step shows. `BRO_DEMO_SIGN_IN=wait|code|same|failed`
    /// picks how it goes.
    fn demo(&self, who: &Who) {
        let how = std::env::var("BRO_DEMO_SIGN_IN").unwrap_or_default();
        let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        pause(400);
        self.say(Phase::Browser(Link { url: "https://claude.ai/oauth/authorize".into(), gives_code: how == "code" }));
        if matches!(how.as_str(), "wait" | "code") {
            return;
        }
        pause(3500);
        if self.cancelled() {
            return;
        }
        if how == "failed" {
            return self.say(Phase::Failed("The sign-in page took too long to answer.".into()));
        }
        let all = self.svc.state().profiles.ready().cloned().unwrap_or_default();
        let twin = all.iter().find(|p| p.is_codex() == (who.harness() == Some(Harness::Codex)) && p.id != who.id() && !p.is_local() && !p.is_gemini()).filter(|_| how == "same").cloned();
        let mut profile = match who {
            Who::New(kind, name) => profiles::describe(*kind, name, profiles::dir_for(*kind, name)),
            Who::Again(p) => (**p).clone(),
            Who::Google => profiles::describe(ProfileKind::GeminiSubscription, "local", profiles::dir_for(ProfileKind::GeminiSubscription, "local")),
        };
        profile.authenticated = true;
        profile.email = twin.as_ref().map_or(Some("me@studio.example".into()), |p| p.email.clone());
        profile.plan = Some(twin.as_ref().and_then(|p| p.plan.clone()).unwrap_or_else(|| "max".into()));
        self.svc.update(|st| {
            if let super::Avail::Ready(ps) = &mut st.profiles {
                match ps.iter_mut().find(|p| p.id == profile.id) {
                    Some(p) => *p = profile.clone(),
                    None => {
                        let at = ps.iter().rposition(|p| p.is_codex() == profile.is_codex() && !p.is_gemini()).map_or(ps.len(), |i| i + 1);
                        ps.insert(at, profile.clone());
                    }
                }
            }
        });
        self.say(Phase::Done { profile: Box::new(profile), same_as: twin.map(|p| p.id) });
    }
}

/// Open a sign-in page in the browser. A development build can name a stand-in (`BRO_DEV_BROWSER`).
pub fn open_page(url: &str) {
    if cfg!(test) {
        return;
    }
    #[cfg(debug_assertions)]
    if let Some(program) = std::env::var_os("BRO_DEV_BROWSER") {
        let _ = std::process::Command::new(program).arg(url).spawn();
        return;
    }
    let _ = crate::panes::links::open(url);
}

/// How the page names an account's plan: "Max", "API key".
pub fn plan_word(p: &Profile) -> Option<String> {
    let plan = p.plan.as_deref().filter(|p| !p.is_empty())?;
    if plan == "api" {
        return Some("API key".into());
    }
    let mut chars = plan.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect())
}

impl Services {
    /// Start signing `who` in. `waker` wakes the page at each step.
    pub fn sign_in(&self, who: Who, waker: Waker) -> SignIn {
        let handle = SignIn::new(Phase::Starting);
        let job = Job { svc: self.clone(), shared: handle.0.clone(), waker };
        // tests drive the page themselves
        if cfg!(test) {
            return handle;
        }
        std::thread::spawn(move || {
            if job.svc.is_demo() {
                return job.demo(&who);
            }
            match job.work(who) {
                Ok(Some(profile)) => {
                    workers::load_profiles(&job.svc);
                    let same_as = job.svc.state().profiles.ready().and_then(|all| profiles::same_account(all, &profile)).map(|p| p.id.clone());
                    job.say(Phase::Done { profile: Box::new(profile), same_as });
                }
                Ok(None) => {}
                Err(why) => job.say(Phase::Failed(why)),
            }
        });
        handle
    }

    /// Whether a Gemini key is already on this computer (its environment, or bro's own keys). Reads small files.
    pub fn gemini_key_here(&self) -> bool {
        !self.is_demo() && guard("gemini key", || bro_core::config::Config::load().ok().and_then(|c| bro_core::gemini_api::detected_key(&c)).is_some()).unwrap_or(false)
    }
}
