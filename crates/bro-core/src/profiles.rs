//! A profile is one isolated login directory (v1 semantics, no schema file).
//!
//! * Claude: `~/.claude` ("claude:local") and each `~/.claude-max-pool/accounts/<name>`
//!   (a `CLAUDE_CONFIG_DIR`, v1 `claude-accounts.js`).
//! * Codex: `~/.codex` ("codex:local") and each `~/.bro/codex-profiles/<name>`
//!   (a `CODEX_HOME`, v1 `codex-profiles.js`).
use crate::creds;
use crate::paths;
use anyhow::{Context, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    /// `~/.claude`
    ClaudeLocal,
    /// `~/.claude-max-pool/accounts/<name>` (a CLAUDE_CONFIG_DIR)
    ClaudeAccount,
    /// `~/.codex`
    CodexLocal,
    /// `~/.bro/codex-profiles/<name>` (a CODEX_HOME)
    CodexProfile,
    /// A Gemini API key, independent of the harness used to launch it.
    GeminiApi,
    /// The Google AI subscription signed in with `bro gemini login`.
    GeminiSubscription,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    /// Stable id: "claude:local", "claude:<name>", "codex:local", "codex:<name>"
    pub id: String,
    pub kind: ProfileKind,
    pub name: String,
    pub dir: std::path::PathBuf,
    pub authenticated: bool,
    /// e.g. "max", "pro", "plus" (Claude subscriptionType / Codex chatgpt_plan_type)
    pub plan: Option<String>,
    /// Claude rateLimitTier, if any
    pub tier: Option<String>,
    /// Dedup identity: Claude `accountUuid:organizationUuid`, Codex account user id
    pub identity: Option<String>,
    pub email: Option<String>,
}

impl Profile {
    pub fn is_gemini(&self) -> bool { matches!(self.kind, ProfileKind::GeminiApi | ProfileKind::GeminiSubscription) }
    pub fn is_gemini_api(&self) -> bool { self.kind == ProfileKind::GeminiApi }
    pub fn is_gemini_subscription(&self) -> bool { self.kind == ProfileKind::GeminiSubscription }
    pub fn is_claude(&self) -> bool { matches!(self.kind, ProfileKind::ClaudeLocal | ProfileKind::ClaudeAccount) }
    pub fn is_codex(&self) -> bool { matches!(self.kind, ProfileKind::CodexLocal | ProfileKind::CodexProfile) }
    /// The machine's own login (`claude:local` / `codex:local`).
    pub fn is_local(&self) -> bool { matches!(self.kind, ProfileKind::ClaudeLocal | ProfileKind::CodexLocal) || (self.is_gemini() && self.name == "local") }
}

pub fn is_gemini_id(id: &str) -> bool { id.starts_with("gemini:") || id.starts_with("gemini-sub:") }

/// Settings copied into a new Codex profile from `~/.codex` (v1 `SEEDED`).
const CODEX_SEEDED: [&str; 6] = ["config.toml", "AGENTS.md", "prompts", "skills", "hooks", "hooks.json"];

fn sorted_subdirs(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// Build a profile from its kind and directory (reads its credential files).
pub fn describe(kind: ProfileKind, name: &str, dir: PathBuf) -> Profile {
    let (prefix, label) = match kind {
        ProfileKind::ClaudeLocal => ("claude", "local"),
        ProfileKind::CodexLocal => ("codex", "local"),
        ProfileKind::ClaudeAccount => ("claude", name),
        ProfileKind::CodexProfile => ("codex", name),
        ProfileKind::GeminiApi => ("gemini", name),
        ProfileKind::GeminiSubscription => ("gemini-sub", "local"),
    };
    let mut p = Profile {
        id: format!("{prefix}:{label}"),
        kind,
        name: label.to_string(),
        dir,
        authenticated: false,
        plan: None,
        tier: None,
        identity: None,
        email: None,
    };
    if p.is_gemini_subscription() {
        if let Some(account) = crate::gemini::account(&p.dir.join("oauth.json")) {
            p.authenticated = true; p.plan = account.tier_name.or(account.tier); p.email = account.email;
        }
    } else if p.is_gemini_api() {
        p.authenticated = crate::gemini_api::key(&p).is_some();
        p.plan = Some("API key".into());
    } else if p.is_claude() {
        let login = creds::claude_login(&p.dir);
        p.authenticated = login.authenticated;
        p.plan = login.plan;
        p.tier = login.tier;
        p.identity = login.identity;
        p.email = login.email;
    } else {
        let login = creds::codex_login(&p.dir);
        p.authenticated = login.authenticated;
        p.plan = login.plan;
        p.identity = login.identity;
        p.email = login.email;
    }
    p
}

/// Claude profiles only: local first, then pool accounts alphabetically.
pub fn list_claude() -> Vec<Profile> {
    let mut out = vec![describe(ProfileKind::ClaudeLocal, "local", paths::claude_local_dir())];
    let root = paths::claude_accounts_dir();
    out.extend(sorted_subdirs(&root).into_iter().map(|n| {
        let dir = root.join(&n);
        describe(ProfileKind::ClaudeAccount, &n, dir)
    }));
    out
}

/// Codex profiles only: local first, then bro's codex profiles alphabetically.
pub fn list_codex() -> Vec<Profile> {
    let mut out = vec![describe(ProfileKind::CodexLocal, "local", paths::codex_local_dir())];
    let root = paths::codex_profiles_dir();
    out.extend(sorted_subdirs(&root).into_iter().map(|n| {
        let dir = root.join(&n);
        describe(ProfileKind::CodexProfile, &n, dir)
    }));
    out
}

/// All profiles, local first then alphabetical. Cheap (reads small JSON files).
pub fn list() -> Vec<Profile> {
    let mut all = list_claude();
    all.extend(list_codex());
    let subscription = describe(ProfileKind::GeminiSubscription, "local", dir_for(ProfileKind::GeminiSubscription, "local"));
    if subscription.authenticated { all.push(subscription); }
    let root = paths::bro_dir().join("gemini-profiles");
    let local = describe(ProfileKind::GeminiApi, "local", root.join("local"));
    if local.authenticated { all.push(local); }
    all.extend(sorted_subdirs(&root).into_iter().filter(|n| n != "local").map(|n| describe(ProfileKind::GeminiApi, &n, root.join(&n))));
    all
}

/// Proxy mode's members among `all`: the signed-in subscription logins of one family (Claude, or
/// Codex signed in with ChatGPT: an API-key login isn't a subscription), one per account (two folders
/// signed in as the same account count once), in list order: the machine's own login first.
pub fn subscription_logins_in(all: &[Profile], claude: bool) -> Vec<&Profile> {
    let mut seen = std::collections::HashSet::new();
    all.iter()
        .filter(|p| if claude { p.is_claude() } else { p.is_codex() && p.plan.as_deref() != Some("api") })
        .filter(|p| p.authenticated)
        .filter(|p| p.identity.as_deref().is_none_or(|i| seen.insert(i.to_string())))
        .collect()
}

/// [`subscription_logins_in`] over the logins on disk.
pub fn subscription_logins(claude: bool) -> Vec<Profile> {
    let all = if claude { list_claude() } else { list_codex() };
    subscription_logins_in(&all, claude).into_iter().cloned().collect()
}

/// The login a proxy-mode session runs as when it names none of its own: the machine's own login
/// when it's signed in, else the first other one. Its folder holds the session's settings and
/// transcript; the requests go to whichever login has the most usage left.
pub fn shared_home_in(all: &[Profile], claude: bool) -> Option<&Profile> {
    subscription_logins_in(all, claude).into_iter().next()
}

/// Split "claude:work" into its family and name.
pub fn parse_id(id: &str) -> Option<(ProfileKind, &str)> {
    let (family, name) = id.split_once(':')?;
    match (family, name) {
        ("claude", "local") => Some((ProfileKind::ClaudeLocal, name)),
        ("codex", "local") => Some((ProfileKind::CodexLocal, name)),
        ("claude", n) if safe_component(n) => Some((ProfileKind::ClaudeAccount, n)),
        ("codex", n) if safe_component(n) => Some((ProfileKind::CodexProfile, n)),
        ("gemini", n) if safe_component(n) => Some((ProfileKind::GeminiApi, n)),
        ("gemini-sub", "local") => Some((ProfileKind::GeminiSubscription, name)),
        _ => None,
    }
}

/// The directory a profile id maps to, whether or not it exists.
pub fn dir_for(kind: ProfileKind, name: &str) -> PathBuf {
    match kind {
        ProfileKind::ClaudeLocal => paths::claude_local_dir(),
        ProfileKind::CodexLocal => paths::codex_local_dir(),
        ProfileKind::ClaudeAccount => paths::claude_accounts_dir().join(name),
        ProfileKind::CodexProfile => paths::codex_profiles_dir().join(name),
        ProfileKind::GeminiApi => paths::bro_dir().join("gemini-profiles").join(name),
        ProfileKind::GeminiSubscription => paths::bro_dir().join("gemini"),
    }
}

/// A profile by id. Local profiles always resolve; named ones only if their dir exists.
pub fn get(id: &str) -> Option<Profile> {
    let (kind, name) = parse_id(id)?;
    let dir = dir_for(kind, name);
    let named = matches!(kind, ProfileKind::ClaudeAccount | ProfileKind::CodexProfile) || (kind == ProfileKind::GeminiApi && name != "local");
    if named && !dir.is_dir() {
        return None;
    }
    Some(describe(kind, name, dir))
}

/// Create an empty Claude account dir / seeded Codex profile (v1 `seedProfile`).
pub fn create(kind: ProfileKind, name: &str) -> anyhow::Result<Profile> {
    let name = name.trim();
    if !valid_name(name) {
        bail!("Use 1–40 letters, digits, dots, dashes or underscores. The name 'local' is reserved.");
    }
    let dir = dir_for(kind, name);
    match kind {
        ProfileKind::ClaudeLocal | ProfileKind::CodexLocal => bail!("the local profile always exists"),
        ProfileKind::GeminiApi => { create_named_dir(&dir)?; }
        ProfileKind::GeminiSubscription => bail!("Use Google sign-in to connect a Gemini subscription."),
        ProfileKind::ClaudeAccount => {
            create_named_dir(&dir)?;
        }
        ProfileKind::CodexProfile => {
            create_named_dir(&dir)?;
            let from = paths::codex_local_dir();
            for item in CODEX_SEEDED {
                let (src, dst) = (from.join(item), dir.join(item));
                if src.exists() && !dst.exists() {
                    // Settings are a convenience — a profile without them still works.
                    let _ = copy_tree(&src, &dst);
                }
            }
        }
    }
    Ok(describe(kind, name, dir))
}

fn create_named_dir(dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir.parent().context("profile directory has no parent")?)?;
    std::fs::create_dir(dir).with_context(|| {
        if dir.exists() { "A profile with that name already exists. Choose another name or log in to the existing profile.".to_string() }
        else { format!("creating {}", dir.display()) }
    })
}

/// Delete a named profile's directory. Local logins are never removed.
pub fn remove(id: &str) -> anyhow::Result<()> {
    let (kind, name) = parse_id(id).ok_or_else(|| anyhow!("unknown profile id {id:?}"))?;
    if matches!(kind, ProfileKind::ClaudeLocal | ProfileKind::CodexLocal) || matches!(kind, ProfileKind::GeminiSubscription) || (kind == ProfileKind::GeminiApi && name == "local") {
        bail!("refusing to remove the machine's own login ({id})");
    }
    let dir = dir_for(kind, name);
    if !dir.exists() {
        bail!("no such profile: {id}");
    }
    let root = dir.parent().context("profile directory has no parent")?.canonicalize()?;
    let resolved = dir.canonicalize()?;
    if resolved.parent() != Some(root.as_path()) {
        bail!("Profile directory points outside its profile folder; remove the link manually.");
    }
    if kind == ProfileKind::ClaudeAccount {
        crate::claude_shared::unshare_skills(&dir);
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))
}

/// Names for new profiles. Existing longer v1 names still resolve through `parse_id`.
pub fn valid_name(name: &str) -> bool {
    safe_component(name)
        && name.len() <= 40
        && !name.eq_ignore_ascii_case("local")
        && !name.ends_with('.')
        && !crate::util::windows_reserved_name(name)
}

fn safe_component(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".."
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Command that performs an interactive login for this profile inside a PTY
/// (claude with CLAUDE_CONFIG_DIR then `/login`; `codex login` with CODEX_HOME).
pub fn login_command(profile: &Profile) -> crate::launch::CommandSpec {
    login_with(profile, &[])
}

/// Command that signs this profile in through the browser with no terminal ([`crate::sign_in`]):
/// `claude auth login` with CLAUDE_CONFIG_DIR, `codex login` with CODEX_HOME.
pub fn sign_in_command(profile: &Profile) -> crate::launch::CommandSpec {
    login_with(profile, &["auth", "login"])
}

fn login_with(profile: &Profile, claude_args: &[&str]) -> crate::launch::CommandSpec {
    let cwd = crate::util::home_dir();
    if profile.is_claude() {
        let (program, args) = crate::launch::program_and_args("claude", claude_args.iter().map(|a| a.to_string()).collect());
        let mut spec = crate::launch::CommandSpec {
            program,
            args,
            cwd,
            label: format!("login · claude · {}", profile.name),
            env_remove: ["ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"].map(String::from).to_vec(),
            ..Default::default()
        };
        if profile.kind == ProfileKind::ClaudeLocal {
            spec.env_remove.push("CLAUDE_CONFIG_DIR".into());
        } else {
            spec.env.push(("CLAUDE_CONFIG_DIR".into(), profile.dir.to_string_lossy().into_owned()));
        }
        spec
    } else {
        let (program, args) = crate::launch::program_and_args("codex", vec!["login".into()]);
        crate::launch::CommandSpec {
            program,
            args,
            cwd,
            label: format!("login · codex · {}", profile.name),
            env: vec![("CODEX_HOME".into(), profile.dir.to_string_lossy().into_owned())],
            ..Default::default()
        }
    }
}

/// What typed or pasted text is as a profile name: spaces and the like become dashes, anything else a name can't
/// hold is left out ("Acme Dental" → "Acme-Dental").
pub fn tidy_name(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let c = match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') => c,
            c if c.is_whitespace() || matches!(c, '@' | '/' | '+' | ':' | ',') => '-',
            _ => continue,
        };
        if out.len() < 40 && !(c == '-' && (out.is_empty() || out.ends_with('-'))) {
            out.push(c);
        }
    }
    out
}

/// A free name for one more profile of this kind: "account-2" beside the computer's own login.
pub fn suggest_name(kind: ProfileKind, all: &[Profile]) -> String {
    let family = |p: &&Profile| match kind {
        ProfileKind::ClaudeLocal | ProfileKind::ClaudeAccount => p.is_claude(),
        ProfileKind::CodexLocal | ProfileKind::CodexProfile => p.is_codex(),
        ProfileKind::GeminiApi | ProfileKind::GeminiSubscription => p.is_gemini_api(),
    };
    let taken: Vec<&str> = all.iter().filter(family).map(|p| p.name.as_str()).collect();
    (taken.len().max(1) + 1..).map(|n| format!("account-{n}")).find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n))).unwrap_or_default()
}

/// Another profile signed in as the same account: the two share one usage limit.
pub fn same_account<'a>(all: &'a [Profile], p: &Profile) -> Option<&'a Profile> {
    let identity = p.identity.as_deref()?;
    all.iter().find(|o| o.id != p.id && o.authenticated && o.is_claude() == p.is_claude() && o.identity.as_deref() == Some(identity))
}

/// Claude Code greets a new account folder with a theme picker and security notes. Signing in from bro skips
/// them: mark them done, with the theme this computer's own Claude uses. Anything already there stays.
pub fn skip_first_run(dir: &Path) {
    let file = dir.join(".claude.json");
    let mut config = crate::util::read_json(&file).filter(|c| c.is_object()).unwrap_or_else(|| serde_json::json!({}));
    if config.get("hasCompletedOnboarding").is_some() {
        return;
    }
    config["hasCompletedOnboarding"] = true.into();
    if config.get("theme").is_none()
        && let Some(theme) = crate::util::read_json(&crate::util::home_dir().join(".claude.json")).and_then(|c| c.get("theme").cloned())
    {
        config["theme"] = theme;
    }
    if let Ok(text) = serde_json::to_vec_pretty(&config) {
        let _ = crate::util::atomic_write(&file, &text);
    }
}

/// Recursive copy (files and directories).
pub(crate) fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dst).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_env::sandbox;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn lists_local_and_accounts_in_order() {
        let sb = sandbox();
        let accounts = paths::claude_accounts_dir();
        write(&accounts.join("zeta").join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"a","subscriptionType":"max","rateLimitTier":"t20"}}"#);
        write(&accounts.join("Alpha").join(".credentials.json"), "{ broken json");
        std::fs::create_dir_all(accounts.join("beta")).unwrap();
        write(&accounts.join("beta").join(".claude.json"), r#"{"oauthAccount":{"accountUuid":"u1","organizationUuid":"o1","emailAddress":"b@x"}}"#);
        write(&paths::codex_profiles_dir().join("smol").join("config.toml"), "");
        write(&sb.home().join(".claude").join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"L"}}"#);

        let all = list();
        let ids: Vec<&str> = all.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["claude:local", "claude:Alpha", "claude:beta", "claude:zeta", "codex:local", "codex:smol"]);
        assert!(all[0].authenticated);
        assert!(!all[1].authenticated);
        assert_eq!(all[2].identity.as_deref(), Some("u1:o1"));
        assert_eq!(all[2].email.as_deref(), Some("b@x"));
        assert!(all[3].authenticated);
        assert_eq!(all[3].plan.as_deref(), Some("max"));
        assert_eq!(all[3].tier.as_deref(), Some("t20"));
        assert!(!all[5].authenticated);
        assert!(get("claude:zeta").unwrap().authenticated);
        assert!(get("claude:nope").is_none());
        assert!(get("codex:local").is_some());
        assert!(get("bogus").is_none());
    }

    #[test]
    fn create_seed_and_remove() {
        let sb = sandbox();
        write(&sb.home().join(".codex").join("config.toml"), "model = \"x\"");
        write(&sb.home().join(".codex").join("prompts").join("a.md"), "hi");
        write(&sb.home().join(".codex").join("auth.json"), "{}");
        let p = create(ProfileKind::CodexProfile, "work").unwrap();
        assert_eq!(p.id, "codex:work");
        assert!(p.dir.join("config.toml").exists());
        assert!(p.dir.join("prompts").join("a.md").exists());
        assert!(!p.dir.join("auth.json").exists());
        let c = create(ProfileKind::ClaudeAccount, "c1").unwrap();
        assert!(c.dir.is_dir());
        assert!(create(ProfileKind::ClaudeAccount, "../x").is_err());
        assert!(create(ProfileKind::ClaudeLocal, "x").is_err());
        remove("codex:work").unwrap();
        assert!(!p.dir.exists());
        assert!(remove("claude:local").is_err());
    }

    #[test]
    fn names() {
        assert!(valid_name("a.b-c_1"));
        assert!(!valid_name(""));
        assert!(!valid_name(".."));
        assert!(!valid_name("a/b"));
        assert!(!valid_name("a b"));
    }

    #[test]
    fn typed_names_become_usable_ones() {
        assert_eq!(tidy_name("Acme Dental"), "Acme-Dental");
        assert_eq!(tidy_name("  ana@example.com "), "ana-example.com-");
        assert_eq!(tidy_name("naïve (2)!"), "nave-2");
        assert_eq!(tidy_name(&"x".repeat(60)).len(), 40);
    }

    #[test]
    fn suggests_a_free_name_and_spots_the_same_account() {
        let _sb = sandbox();
        let p = |kind, name: &str, identity: Option<&str>| Profile { identity: identity.map(Into::into), authenticated: identity.is_some(), ..describe(kind, name, "/none".into()) };
        let all = [
            p(ProfileKind::ClaudeLocal, "local", Some("u1:o1")),
            p(ProfileKind::ClaudeAccount, "Account-3", None),
            p(ProfileKind::CodexLocal, "local", Some("u1:o1")),
        ];
        assert_eq!(suggest_name(ProfileKind::ClaudeAccount, &all), "account-4", "account-3 is taken");
        assert_eq!(suggest_name(ProfileKind::CodexProfile, &all), "account-2");
        assert_eq!(suggest_name(ProfileKind::GeminiApi, &all), "account-2");
        let new = p(ProfileKind::ClaudeAccount, "work", Some("u1:o1"));
        assert_eq!(same_account(&all, &new).map(|p| p.id.as_str()), Some("claude:local"));
        assert!(same_account(&all, &p(ProfileKind::ClaudeAccount, "work", Some("u2:o1"))).is_none());
        assert!(same_account(&all, &p(ProfileKind::ClaudeAccount, "work", None)).is_none());
        assert!(same_account(&all, &all[0]).is_none(), "never itself");
    }

    #[test]
    fn a_new_account_starts_at_the_prompt() {
        let sb = sandbox();
        write(&sb.home().join(".claude.json"), r#"{"theme":"light"}"#);
        let dir = paths::claude_accounts_dir().join("w");
        write(&dir.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"a@x"}}"#);
        skip_first_run(&dir);
        let config = crate::util::read_json(&dir.join(".claude.json")).unwrap();
        assert_eq!((config["hasCompletedOnboarding"].as_bool(), config["theme"].as_str(), config["oauthAccount"]["emailAddress"].as_str()), (Some(true), Some("light"), Some("a@x")));
    }

    #[test]
    fn login_commands() {
        let _sb = sandbox();
        let acct = describe(ProfileKind::ClaudeAccount, "w", paths::claude_accounts_dir().join("w"));
        let spec = login_command(&acct);
        assert!(spec.env.iter().any(|(k, v)| k == "CLAUDE_CONFIG_DIR" && v.ends_with('w')));
        let quick = sign_in_command(&acct);
        assert!(quick.args.ends_with(&["auth".to_string(), "login".to_string()]) && quick.env == spec.env && quick.env_remove == spec.env_remove);
        let local = describe(ProfileKind::ClaudeLocal, "local", paths::claude_local_dir());
        assert!(login_command(&local).env_remove.contains(&"CLAUDE_CONFIG_DIR".to_string()));
        let cx = describe(ProfileKind::CodexProfile, "s", paths::codex_profiles_dir().join("s"));
        let spec = login_command(&cx);
        assert_eq!(spec.args.last().map(String::as_str), Some("login"));
        assert!(spec.env.iter().any(|(k, _)| k == "CODEX_HOME"));
    }
}
