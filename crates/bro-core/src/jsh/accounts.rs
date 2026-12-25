//! The other Just Superhuman accounts this Bro can open computers on.
//!
//! Bro on a computer reaches the one account its sign-in was approved for and nothing else (the account server
//! refuses the rest, so a copied sign-in can't open every account its person belongs to). Someone who works with
//! computers on two accounts therefore approves Bro once for each: the main sign-in (`token.json`: credits, this
//! computer's own place on the account) and, here, one file per further account, `~/.bro/jsh/accounts/<id>.json`.
//! Each is a separate device on the account's Devices page and can be revoked on its own.
//!
//! These sign-ins only open computers. They never put this computer on the account, pay for Claude or run work.

use super::{Account, DeviceStart, Outcome, Pending, Stored, cached_account, drive, origin, poll_token, revoke_token, start_device, stored, token_path};
use crate::creds::restrict_permissions;
use crate::util::{atomic_write, now_ms, read_json};
use anyhow::{Context, bail};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// One account this Bro is signed in to.
#[derive(Debug, Clone, PartialEq)]
pub struct SignIn {
    pub stored: Stored,
    pub account: Account,
    /// The sign-in in `token.json`.
    pub main: bool,
}

impl SignIn {
    /// The account's id.
    pub fn id(&self) -> &str {
        &self.account.organization.id
    }

    /// The account's name, as its people know it.
    pub fn name(&self) -> &str {
        let name = self.account.organization.name.trim();
        if name.is_empty() { "Your account" } else { name }
    }
}

fn dir() -> PathBuf {
    token_path().with_file_name("accounts")
}

/// Account ids become file names: only what the account server makes them of.
fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn path(id: &str) -> anyhow::Result<PathBuf> {
    if !valid(id) {
        bail!("Just Superhuman named an account Bro can't keep. Update Bro and try again.");
    }
    Ok(dir().join(format!("{id}.json")))
}

fn read(path: &std::path::Path) -> Option<SignIn> {
    let doc = read_json(path)?;
    let stored: Stored = serde_json::from_value(doc.clone()).ok().filter(|s: &Stored| !s.token.trim().is_empty())?;
    let account: Account = serde_json::from_value(doc.get("account")?.clone()).ok()?;
    // the file's name is the account's id: one renamed or copied over another isn't believed
    (path.file_stem()?.to_str()? == account.organization.id).then_some(SignIn { stored, account, main: false })
}

/// Every account signed in to here: the main one first, the others by name.
pub fn all() -> Vec<SignIn> {
    let main = stored().map(|stored| SignIn { stored, account: cached_account().map(|(a, _)| a).unwrap_or_default(), main: true });
    let mut others: Vec<SignIn> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| read(&p))
        .filter(|s| main.as_ref().is_none_or(|m| m.id() != s.id()))
        .collect();
    others.sort_by_key(|s| s.name().to_lowercase());
    main.into_iter().chain(others).collect()
}

/// The sign-in for account `id`.
pub fn find(id: &str) -> Option<SignIn> {
    all().into_iter().find(|s| s.id() == id)
}

/// What came of an approved sign-in.
#[derive(Debug, Clone, PartialEq)]
pub enum Added {
    /// Account `name` can be opened from here now.
    New(String),
    /// The approval was for account `name`, which this Bro was signed in to already.
    Already(String),
}

/// Keep an approved sign-in. One for the main account adds nothing, so it is given back; one for an account
/// added before replaces the old one, which is given back.
fn keep(token: &str, origin: &str, account: &Account, revoke: &dyn Fn(&str, &str)) -> anyhow::Result<Added> {
    let id = account.organization.id.as_str();
    let file = path(id)?;
    let name = account.organization.name.clone();
    if stored().is_some() && cached_account().is_some_and(|(main, _)| main.organization.id == id) {
        revoke(origin, token);
        return Ok(Added::Already(name));
    }
    let old = read(&file);
    std::fs::create_dir_all(dir())?;
    let doc = json!({ "token": token, "origin": origin, "savedAt": now_ms(), "account": account });
    atomic_write(&file, serde_json::to_string_pretty(&doc)?.as_bytes()).with_context(|| format!("writing {}", file.display()))?;
    restrict_permissions(&file);
    match old {
        Some(old) => {
            revoke(&old.stored.origin, &old.stored.token);
            Ok(Added::Already(name))
        }
        None => Ok(Added::New(name)),
    }
}

/// Sign out of account `id` (never the main one). Ok(whether the server confirmed it): without its answer the
/// sign-in is forgotten here all the same.
pub fn remove(id: &str) -> anyhow::Result<bool> {
    let file = path(id)?;
    let Some(old) = read(&file) else { return Ok(true) };
    let revoked = revoke_token(&old.stored.origin, &old.stored.token).is_ok();
    std::fs::remove_file(&file).with_context(|| format!("removing {}", file.display()))?;
    Ok(revoked)
}

/// Sign out of every further account (signing out of Bro ends them all). False when the server couldn't confirm
/// one of them.
pub(super) fn remove_all() -> bool {
    let ids: Vec<String> = std::fs::read_dir(dir()).into_iter().flatten().flatten().filter_map(|e| e.path().file_stem()?.to_str().map(str::to_string)).collect();
    ids.iter().fold(true, |ok, id| remove(id).unwrap_or(false) && ok)
}

/// Adding an account, as the window shows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Adding {
    /// The code to approve in the browser.
    pub pending: Option<Pending>,
    pub error: Option<String>,
    pub added: Option<Added>,
}

#[derive(Default)]
struct Flow {
    shown: Adding,
    cancel: Option<Arc<AtomicBool>>,
}

static FLOW: Mutex<Flow> = Mutex::new(Flow { shown: Adding { pending: None, error: None, added: None }, cancel: None });

pub fn adding() -> Adding {
    FLOW.lock().shown.clone()
}

/// Ask to be let in to another account (blocks for the first request only), or return the request already
/// waiting. The person picks which account as they approve it in the browser. `changed` runs when it ends.
pub fn add(changed: impl Fn() + Send + 'static) -> anyhow::Result<Pending> {
    if let Some(p) = FLOW.lock().shown.pending.clone().filter(|p| p.expires_at > now_ms()) {
        return Ok(p);
    }
    let origin = stored().map(|s| s.origin).unwrap_or_else(origin);
    let start = start_device(&origin)?;
    let pending = Pending {
        user_code: start.user_code.clone(),
        verification_uri: start.verification_uri.clone(),
        verification_uri_complete: start.verification_uri_complete.clone(),
        expires_at: now_ms() + start.expires_in as i64 * 1000,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut flow = FLOW.lock();
        if let Some(old) = flow.cancel.replace(cancel.clone()) {
            old.store(true, Ordering::Release);
        }
        flow.shown = Adding { pending: Some(pending.clone()), ..Default::default() };
    }
    std::thread::spawn(move || {
        wait(&start, &origin, &cancel);
        changed();
    });
    Ok(pending)
}

fn wait(start: &DeviceStart, origin: &str, cancel: &Arc<AtomicBool>) {
    let mut poll = || poll_token(origin, &start.device_code);
    let mut sleep = |d: Duration| {
        let until = std::time::Instant::now() + d;
        while std::time::Instant::now() < until && !cancel.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    let outcome = drive(start, &mut poll, &mut sleep, &|| cancel.load(Ordering::Acquire));
    let mut flow = FLOW.lock();
    // cancelled, or another request took its place: an approval that slipped in is given back
    if cancel.load(Ordering::Acquire) {
        drop(flow);
        if let Outcome::Done { token, .. } = outcome {
            let _ = revoke_token(origin, &token);
        }
        return;
    }
    flow.cancel = None;
    flow.shown = finish(outcome, origin);
}

fn finish(outcome: Outcome, origin: &str) -> Adding {
    let error = |e: String| Adding { error: Some(e), ..Default::default() };
    match outcome {
        Outcome::Done { token, account } => match keep(&token, origin, &account, &|o, t| {
            let _ = revoke_token(o, t);
        }) {
            Ok(added) => Adding { added: Some(added), ..Default::default() },
            Err(e) => error(format!("{e:#}")),
        },
        Outcome::Denied => error("The request was declined in the browser.".into()),
        Outcome::Expired => error("That code expired before it was approved. Start again for a new one.".into()),
        Outcome::Cancelled => Adding::default(),
        Outcome::Failed(e) => error(e),
    }
}

/// Stop waiting for an approval, and forget how the last one went.
pub fn cancel() {
    let mut flow = FLOW.lock();
    if let Some(c) = flow.cancel.take() {
        c.store(true, Ordering::Release);
    }
    flow.shown = Adding::default();
}

/// Tests and demos: an account document as the server sends it.
#[doc(hidden)]
pub fn account_for_test(id: &str, name: &str) -> Account {
    serde_json::from_value::<Account>(json!({ "organization": { "id": id, "name": name } }) as Value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_env::sandbox;

    #[test]
    fn a_second_account_is_kept_beside_the_main_one_and_never_replaces_it() {
        let _home = sandbox();
        let given_back = Mutex::new(vec![]);
        let revoke = |_: &str, t: &str| given_back.lock().push(t.to_string());
        super::super::save_token("main-token", "https://example.test").unwrap();
        super::super::save_account(&account_for_test("org-main", "Main")).unwrap();

        assert_eq!(keep("second", "https://example.test", &account_for_test("org-b", "Bravo"), &revoke).unwrap(), Added::New("Bravo".into()));
        assert_eq!(keep("third", "https://example.test", &account_for_test("org-a", "alpha"), &revoke).unwrap(), Added::New("alpha".into()));
        let ids: Vec<_> = all().iter().map(|s| (s.id().to_string(), s.main, s.stored.token.clone())).collect();
        assert_eq!(ids, [("org-main".into(), true, "main-token".into()), ("org-a".into(), false, "third".into()), ("org-b".into(), false, "second".into())]);
        assert!(given_back.lock().is_empty());

        // approved again: the newer sign-in takes over and the old one is given back
        assert_eq!(keep("newer", "https://example.test", &account_for_test("org-b", "Bravo"), &revoke).unwrap(), Added::Already("Bravo".into()));
        assert_eq!(find("org-b").unwrap().stored.token, "newer");
        // approved for the main account: nothing to add, so the new one is given back
        assert_eq!(keep("extra", "https://example.test", &account_for_test("org-main", "Main"), &revoke).unwrap(), Added::Already("Main".into()));
        assert_eq!(*given_back.lock(), ["second", "extra"]);
        assert_eq!(stored().unwrap().token, "main-token");
    }

    #[test]
    fn an_account_id_never_leaves_the_accounts_folder() {
        let _home = sandbox();
        for id in ["", "../token", "a/b", "a\\b", "a.b", "c:x"] {
            assert!(keep("t", "https://example.test", &account_for_test(id, "X"), &|_, _| {}).is_err(), "{id:?}");
            assert!(remove(id).is_err(), "{id:?}");
        }
        assert!(all().is_empty());
    }

    #[test]
    fn a_file_under_another_accounts_name_is_not_believed() {
        let _home = sandbox();
        keep("t", "https://example.test", &account_for_test("org-a", "A"), &|_, _| {}).unwrap();
        std::fs::copy(dir().join("org-a.json"), dir().join("org-b.json")).unwrap();
        assert_eq!(all().len(), 1);
        assert!(find("org-b").is_none());
    }

    #[test]
    fn how_a_request_ended_is_said_in_plain_words() {
        let _home = sandbox();
        assert!(finish(Outcome::Denied, "").error.unwrap().contains("declined"));
        assert!(finish(Outcome::Expired, "").error.unwrap().contains("expired"));
        assert_eq!(finish(Outcome::Cancelled, ""), Adding::default());
    }
}
