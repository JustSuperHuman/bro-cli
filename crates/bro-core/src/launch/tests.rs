//! launch::build across harness × route combinations (all inside a sandboxed home).
use super::*;
use crate::browser::BrowserMode;
use crate::util::test_env::{Sandbox, sandbox};
use serde_json::{Value, json};
use std::path::Path;

const PROXY: &str = "http://127.0.0.1:3458";

#[test]
fn telegram_routes_use_the_nearest_root_and_only_the_requested_group() {
    let sb = setup();
    let config = sb.bro().join("telegram.toml");
    let root = sb.home().join("work");
    let nested = root.join("team");
    let key = "BRO_TELEGRAM_GROUP";
    let mut launch = spec(Harness::Codex, None, None, None);
    launch.cwd = nested.join("src");
    assert!(removes(&build(&launch, &ctx()).unwrap(), key));
    let contents = format!("fallback = 'other'\n[groups]\ngym = ['{}']\nteam = ['{}']\n", root.display(), nested.display());
    std::fs::write(&config, &contents).unwrap();
    assert_eq!(crate::justwatch::telegram_group(&root).as_deref(), Some("gym"));
    assert_eq!(crate::justwatch::telegram_group(&root.join("team-old")).as_deref(), Some("gym"));
    assert_eq!(crate::justwatch::telegram_group(&sb.home().join("work-old")).as_deref(), Some("other"));
    for harness in Harness::ALL {
        launch.harness = harness;
        let command = build(&launch, &ctx()).unwrap();
        assert_eq!(env(&command, key), Some("team"));
        let brief = match harness {
            Harness::Codex | Harness::Antigravity => command.args.join(" "),
            _ => {
                let args = &command.args;
                let file = args.iter().find_map(|a| a.strip_prefix("--append-system-prompt="))
                    .or_else(|| args.windows(2).find(|w| matches!(w[0].as_str(), "--append-system-prompt-file" | "--append-system-prompt")).map(|w| w[1].as_str()));
                std::fs::read_to_string(file.unwrap()).unwrap()
            }
        };
        assert!(brief.contains("JustWatch group `team`"), "{harness:?}");
    }
    for bad in [contents.replace("team =", "ALL ="), contents.replace("team =", "'x,all' ="),
                contents.replace(&nested.display().to_string(), &root.display().to_string()), "bad toml".into()] {
        std::fs::write(&config, bad).unwrap();
        assert_eq!(crate::justwatch::telegram_group(&nested), None);
    }
}

#[test]
fn gemini_api_profiles_route_every_harness_without_putting_the_key_in_the_command() {
    let _sandbox = setup();
    let p = profiles::create(profiles::ProfileKind::GeminiApi, "work").unwrap();
    crate::gemini_api::save_key(&p.dir, "private-test-key").unwrap();
    for harness in Harness::ALL.into_iter().filter(|h| *h != Harness::Antigravity) {
        let command = build(&spec(harness, Some("gemini:work"), None, Some("gemini-text")), &ctx()).unwrap();
        let route = command.route.as_ref().expect("every harness translates through Bro");
        assert_eq!(route.upstream, "gemini:work");
        assert_eq!(route.model.as_deref(), Some("gemini-text"));
        assert!(!format!("{command:?}").contains("private-test-key"));
        assert!(matches!(resolve_upstream(&route.upstream, route.model.as_deref(), &crate::config::Config::default()).unwrap(), UpstreamTarget::OpenAiChat { base_url, api_key: Some(key) } if base_url == crate::gemini_api::BASE && key == "private-test-key"));
    }
}

#[test]
fn gemini_subscription_profiles_route_every_harness_to_google_sign_in() {
    let _sandbox = setup();
    let path = crate::gemini::creds_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"refresh_token":"fake-subscription","email":"me@example.com","tier_name":"Google AI Ultra"}"#).unwrap();
    let profile = profiles::list().into_iter().find(|p| p.is_gemini_subscription()).unwrap();
    assert_eq!(profile.id, "gemini-sub:local");
    assert!(profile.is_local());
    assert!(!profile.is_gemini_api());
    for harness in Harness::ALL.into_iter().filter(|h| *h != Harness::Antigravity) {
        let missing = build(&spec(harness, Some(&profile.id), None, Some("gemini-4-argon-high")), &LaunchCtx::default()).unwrap_err();
        assert!(missing.is::<ProxyRequired>(), "the host must be able to start a missing proxy: {missing:#}");
        let command = build(&spec(harness, Some(&profile.id), None, Some("gemini-4-argon-high")), &ctx()).unwrap();
        if harness == Harness::Claude {
            assert_eq!(env(&command, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"), Some("1048576"));
            assert_eq!(env(&command, "CLAUDE_CODE_MAX_OUTPUT_TOKENS"), Some("65536"));
        }
        let route = command.route.unwrap();
        assert_eq!(route.upstream, profile.id);
        assert!(matches!(resolve_upstream(&route.upstream, route.model.as_deref(), &crate::config::Config::default()).unwrap(), UpstreamTarget::GeminiCodeAssist { creds_file } if creds_file == path));
    }
    assert!(profiles::remove(&profile.id).is_err());
}

#[test]
fn antigravity_launches_the_native_cli_and_resumes_by_conversation_id() {
    let _sb = setup();
    let mut launch = spec(Harness::Antigravity, None, None, Some("gemini"));
    launch.resume = Some(Resume { session_id: "conversation-42".into(), fork: false });
    let command = build(&launch, &ctx()).unwrap();
    assert!(std::path::Path::new(&command.program).file_stem().is_some_and(|p| p == "agy"));
    assert_eq!(command.args, ["--model", "gemini", "--conversation", "conversation-42"]);
    assert_eq!(command.cwd, launch.cwd);
    assert!(command.route.is_none());
    launch.permission = Permission::Auto;
    assert_eq!(&build(&launch, &ctx()).unwrap().args[..2], ["--mode", "auto"]);
    launch.permission = Permission::Skip;
    assert_eq!(build(&launch, &ctx()).unwrap().args[0], "--dangerously-skip-permissions");
    launch.profile_id = Some("gemini-sub:local".into());
    assert!(build(&launch, &ctx()).is_err());
}

/// Focus view and spinner tips at Claude's defaults, so `--settings` only shows up in the tests about it.
fn ctx() -> LaunchCtx {
    let mut claude_env = crate::claude_env::ClaudeEnvSettings::default();
    claude_env.set_choice(crate::claude_env::knob("focus").unwrap(), 1);
    claude_env.set_choice(crate::claude_env::knob("spinner_tips").unwrap(), 1);
    claude_env.set_choice(crate::claude_env::knob(crate::coauthor::KNOB).unwrap(), 1);
    LaunchCtx { proxy_base: Some(PROXY.into()), proxy_token: Some("tok".into()), route_native: false, claude_env, ..Default::default() }
}

fn spec(harness: Harness, profile: Option<&str>, provider: Option<&str>, model: Option<&str>) -> LaunchSpec {
    LaunchSpec {
        harness,
        profile_id: profile.map(str::to_string),
        provider_id: provider.map(str::to_string),
        model: model.map(str::to_string),
        cwd: PathBuf::from("/work"),
        resume: None,
        permission: Permission::Default,
        browser: BrowserMode::Off,
        extra_args: vec![],
        orchestrator: false,
        studio: None,
    }
}

fn env<'a>(c: &'a CommandSpec, k: &str) -> Option<&'a str> {
    c.env.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
}

fn removes(c: &CommandSpec, k: &str) -> bool {
    c.env_remove.iter().any(|x| x == k)
}

fn has_seq(args: &[String], seq: &[&str]) -> bool {
    args.windows(seq.len()).any(|w| w.iter().zip(seq).all(|(a, b)| a == b))
}

/// Accounts, a codex profile and provider keys.
fn setup() -> Sandbox {
    let sb = sandbox();
    let acct = crate::paths::claude_accounts_dir();
    for name in ["work", "other"] {
        std::fs::create_dir_all(acct.join(name)).unwrap();
        std::fs::write(acct.join(name).join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"a"}}"#).unwrap();
    }
    std::fs::create_dir_all(crate::paths::codex_profiles_dir().join("smol")).unwrap();
    std::fs::create_dir_all(sb.bro()).unwrap();
    std::fs::write(
        crate::paths::config_path(),
        json!({ "keys": { "zai": "z-key", "openai": "o-key", "meta": "m-key" } }).to_string(),
    )
    .unwrap();
    sb
}

#[test]
fn installed_justbrowse_reaches_local_and_pooled_sessions_without_a_browser_toggle() {
    let sb = setup();
    use crate::util::atomic_write;
    atomic_write(&crate::justbrowse::extension_dir().join("manifest.json"), b"{}").unwrap();
    atomic_write(&crate::justbrowse::install_dir().join("bridge/dist/cli.js"), b"// bridge").unwrap();
    let skill = crate::tool_skills::cache_dir(crate::tool_skills::BROWSER);
    atomic_write(&skill.join("SKILL.md"), b"---\nname: justbrowse-browser\n---\n").unwrap();
    atomic_write(&skill.join("references/tools.md"), b"complete reference").unwrap();
    for profile in [None, Some("claude:work")] {
        let mut s = spec(Harness::Claude, profile, None, None);
        s.extra_args = vec!["--".into(), "a literal prompt".into()];
        let command = build(&s, &ctx()).unwrap();
        let home = profile.map_or_else(crate::paths::claude_local_dir, |_| crate::paths::claude_accounts_dir().join("work"));
        let config = home.join("bro-browser/justbrowse-mcp.json");
        assert!(has_seq(&command.args, &["--mcp-config", &config.to_string_lossy()]));
        assert!(command.args.iter().position(|a| a == "--mcp-config").unwrap() < command.args.iter().position(|a| a == "--").unwrap());
        assert!(home.join("skills/justbrowse-browser/references/tools.md").is_file());
        s.extra_args = vec!["--strict-mcp-config".into()];
        let strict = build(&s, &ctx()).unwrap();
        assert!(!strict.args.iter().any(|a| a.ends_with("justbrowse-mcp.json")));
    }
    for profile in [None, Some("codex:smol")] {
        let command = build(&spec(Harness::Codex, profile, None, None), &ctx()).unwrap();
        assert!(command.args.iter().any(|a| a == "mcp_servers.justbrowse.url=\"http://127.0.0.1:12306/mcp\""));
        assert!(has_seq(&command.args, &["-c", "mcp_servers.justbrowse.required=false"]));
        assert!(has_seq(&command.args, &["-c", "mcp_servers.justbrowse.startup_timeout_sec=5"]));
        assert!(has_seq(&command.args, &["--disable", "computer_use"]));
        let home = profile.map_or_else(crate::paths::codex_local_dir, |_| crate::paths::codex_profiles_dir().join("smol"));
        assert!(home.join("skills/justbrowse-browser/.bro-managed").is_file());
    }
    let custom = crate::paths::codex_profiles_dir().join("smol/config.toml");
    atomic_write(&custom, b"[mcp_servers.justbrowse]\ncommand = 'custom-bridge'\nenabled = false\n").unwrap();
    let command = build(&spec(Harness::Codex, Some("codex:smol"), None, None), &ctx()).unwrap();
    assert!(!command.args.iter().any(|a| a.starts_with("features.apps")), "a ChatGPT login keeps its apps");
    assert!(!command.args.iter().any(|a| a.starts_with("mcp_servers.justbrowse.")), "preserve custom transports and disabled entries");
    assert!(!sb.home().join(".claude.json").exists(), "Bro does not edit global agent configuration");
    atomic_write(&sb.home().join(".claude.json"), br#"{"mcpServers":{"justbrowse":{"command":"custom-bridge"}},"disabledMcpServers":["justbrowse"]}"#).unwrap();
    let command = build(&spec(Harness::Claude, None, None, None), &ctx()).unwrap();
    assert!(!command.args.iter().any(|a| a.ends_with("justbrowse-mcp.json")), "preserve the user's own browser MCP and disabled setting");
}

#[test]
fn codex_can_start_before_justbrowse_and_reuse_the_installed_proxy() {
    let sb = setup();
    use crate::util::atomic_write;
    let node = sb.home().join(if cfg!(windows) { "bin/node.exe" } else { "bin/node" });
    atomic_write(&node, b"node").unwrap();
    let dist = crate::justbrowse::install_dir().join("bridge").join("dist");
    atomic_write(&crate::justbrowse::extension_dir().join("manifest.json"), b"{}").unwrap();
    atomic_write(&dist.join("cli.js"), b"// bridge").unwrap();
    let script = dist.join("mcp").join("mcp-server-stdio.js");
    atomic_write(&script, b"// proxy").unwrap();
    let config = dist.join("mcp/stdio-config.json");
    crate::util::write_json_pretty(&config, &json!({"url": crate::justbrowse::MCP_URL})).unwrap();
    for profile in [None, Some("codex:smol")] {
        let command = build(&spec(Harness::Codex, profile, None, None), &ctx()).unwrap();
        for value in [
            format!("command={}", json!(which("node").unwrap())),
            format!("args=[{}]", json!(script)),
            "env_vars=[\"BRO_SESSION_ID\"]".into(),
            "required=false".into(),
            "startup_timeout_sec=5".into(),
        ] {
            assert!(has_seq(&command.args, &["-c", &format!("mcp_servers.justbrowse.{value}")]), "missing {value} in {:?}", command.args);
        }
        assert!(!command.args.iter().any(|a| a.starts_with("mcp_servers.justbrowse.url=") || a.contains("env_http_headers")));
    }
    let home = crate::paths::codex_local_dir().join("config.toml");
    atomic_write(&home, format!("[mcp_servers.justbrowse]\ncommand='node'\nargs=[{}]\n", json!(script)).as_bytes()).unwrap();
    let command = build(&spec(Harness::Codex, None, None, None), &ctx()).unwrap();
    assert!(has_seq(&command.args, &["-c", "mcp_servers.justbrowse.env_vars=[\"BRO_SESSION_ID\"]"]));
    assert!(!command.args.iter().any(|a| a.starts_with("mcp_servers.justbrowse.url=") || a.starts_with("mcp_servers.justbrowse.command=")));
    crate::util::write_json_pretty(&config, &json!({"url":"http://example.org/mcp"})).unwrap();
    assert!(crate::justbrowse::stdio_proxy().is_none());
}

#[test]
fn codex_keeps_a_legacy_justbrowse_url_optional_without_rewriting_the_profile() {
    let _sb = setup();
    use crate::util::atomic_write;
    let path = crate::paths::codex_profiles_dir().join("smol/config.toml");
    let legacy = "[mcp_servers.justbrowse]\nurl='http://127.0.0.1:12306/mcp'\nrequired=true\nstartup_timeout_sec=60\n";
    atomic_write(&path, legacy.as_bytes()).unwrap();
    let mut launch = spec(Harness::Codex, Some("codex:smol"), None, None);
    let command = build(&launch, &ctx()).unwrap();
    assert!(has_seq(&command.args, &["-c", "mcp_servers.justbrowse.required=false"]));
    assert!(has_seq(&command.args, &["-c", "mcp_servers.justbrowse.startup_timeout_sec=5"]));
    assert!(!command.args.iter().any(|a| a.starts_with("mcp_servers.justbrowse.command=")));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy);
    launch.extra_args = vec!["-c".into(), "mcp_servers.justbrowse.required=true".into()];
    let command = build(&launch, &ctx()).unwrap();
    assert!(!command.args.iter().any(|a| a == "mcp_servers.justbrowse.required=false"));
    launch.extra_args.clear();
    for custom in [format!("{legacy}enabled=false\n"), legacy.replace("12306", "54321"), "[mcp_servers.justbrowse]\ncommand='custom'\n".into()] {
        atomic_write(&path, custom.as_bytes()).unwrap();
        let command = build(&launch, &ctx()).unwrap();
        assert!(!command.args.iter().any(|a| a.starts_with("mcp_servers.justbrowse.")));
    }
}

#[test]
fn a_bridge_registered_from_a_checkout_reaches_every_session_once() {
    let sb = setup();
    use crate::util::atomic_write;
    // No Quick Install: the browser runs the bridge from a source checkout.
    let root = sb.home().join("src/JustBrowseMCP");
    let host = root.join("app/native-server/dist/run_host.bat");
    atomic_write(&host, b"@echo off").unwrap();
    atomic_write(&root.join("skills/justbrowse-browser/SKILL.md"), b"---\nname: justbrowse-browser\n---\n").unwrap();
    let manifest = if cfg!(windows) {
        sb.home().join("AppData/Roaming/Google/Chrome")
    } else if cfg!(target_os = "macos") {
        sb.home().join("Library/Application Support/Google/Chrome")
    } else {
        sb.home().join(".config/google-chrome")
    };
    crate::util::write_json_pretty(&manifest.join("NativeMessagingHosts/com.chromemcp.nativehost.json"), &json!({ "path": host })).unwrap();
    assert!(!crate::justbrowse::installed().unwrap().quick_install());
    crate::tool_skills::refresh_browser().unwrap();

    for profile in [None, Some("claude:work")] {
        let command = build(&spec(Harness::Claude, profile, None, None), &ctx()).unwrap();
        assert!(command.args.iter().any(|a| a.ends_with("justbrowse-mcp.json")));
    }
    for profile in [None, Some("codex:smol")] {
        let command = build(&spec(Harness::Codex, profile, None, None), &ctx()).unwrap();
        assert!(command.args.iter().any(|a| a == "mcp_servers.justbrowse.url=\"http://127.0.0.1:12306/mcp\""));
        let home = profile.map_or_else(crate::paths::codex_local_dir, |_| crate::paths::codex_profiles_dir().join("smol"));
        assert!(home.join("skills/justbrowse-browser/.bro-managed").is_file());
    }

    // Installed Bro tools supersede the old launcher path: one MCP registration is enough.
    let browser = crate::browser::browser_root();
    atomic_write(&browser.join("state.json"), json!({ "enabled": true, "backend": "mcp-chrome" }).to_string().as_bytes()).unwrap();
    let mut s = spec(Harness::Claude, None, None, None);
    s.browser = BrowserMode::Auto;
    let command = build(&s, &ctx()).unwrap();
    assert!(!command.args.iter().any(|a| a.ends_with("browser-mcp.json")));
    assert!(command.args.iter().any(|a| a.ends_with("justbrowse-mcp.json")));
}

fn install_fake_cua(sb: &Sandbox) -> PathBuf {
    let binary = sb.home().join("CUA Driver/bin/cua-driver.exe");
    crate::util::atomic_write(&binary, b"driver").unwrap();
    unsafe { std::env::set_var("BRO_CUA_DRIVER", &binary); }
    let skill = crate::tool_skills::cache_dir(crate::cua::SKILL);
    crate::util::atomic_write(&skill.join("SKILL.md"), b"---\nname: cua-driver\n---\nUse CUA").unwrap();
    crate::util::atomic_write(&skill.join("WINDOWS.md"), b"complete platform guide").unwrap();
    binary
}

#[test]
fn cua_wires_every_harness_and_supersedes_saved_native_browser_choices() {
    let sb = setup();
    let binary = install_fake_cua(&sb);
    crate::util::atomic_write(&crate::browser::browser_root().join("state.json"), br#"{"enabled":true,"backend":"claude"}"#).unwrap();
    crate::util::atomic_write(&crate::paths::codex_profiles_dir().join("smol/config.toml"), b"developer_instructions = 'Keep my instructions'\n").unwrap();
    for (harness, profile) in [(Harness::Claude, Some("claude:work")), (Harness::Codex, Some("codex:smol")), (Harness::Pi, None), (Harness::Omp, None)] {
        let mut s = spec(harness, profile, None, None);
        s.browser = BrowserMode::Chrome;
        s.resume = Some(Resume { session_id: "existing-session".into(), fork: false });
        s.extra_args = vec!["--".into(), "literal --chrome prompt".into()];
        if harness == Harness::Claude {
            s.extra_args.splice(0..0, ["--chrome".into(), "--disallowedTools=WebFetch".into()]);
        }
        let command = build(&s, &ctx()).unwrap();
        assert_eq!(&command.args[command.args.len() - 2..], ["--", "literal --chrome prompt"]);
        let home = match harness {
            Harness::Claude => crate::paths::claude_accounts_dir().join("work"),
            Harness::Codex => crate::paths::codex_profiles_dir().join("smol"),
            Harness::Pi => crate::paths::pi_agent_dir(),
            Harness::Omp => crate::paths::omp_agent_dir(),
            Harness::Antigravity => unreachable!("this test covers the existing automation installers"),
        };
        assert!(home.join("skills/cua-driver/WINDOWS.md").is_file());
        match harness {
            Harness::Claude => {
                assert!(command.args.contains(&"--no-chrome".into()));
                assert!(!command.args.contains(&"--chrome".into()));
                assert_eq!(env(&command, "CLAUDE_CODE_ENABLE_CFC"), Some("false"));
                let deny = command.args.iter().find(|s| s.starts_with("--disallowedTools=")).unwrap();
                assert!(deny.contains("WebFetch") && deny.contains("mcp__computer") && !deny.contains("mcp__cua-driver"));
                let rules: Vec<&str> = deny.strip_prefix("--disallowedTools=").unwrap().split(',').collect();
                assert!(!rules.contains(&"Computer") && !rules.contains(&"computer"));
                let config = home.join("bro-browser/cua-mcp.json");
                let json = crate::util::read_json(&config).unwrap();
                assert_eq!(json["mcpServers"]["cua-driver"]["command"], binary.to_string_lossy().as_ref());
                assert_eq!(json["mcpServers"]["cua-driver"]["args"], json!(["mcp"]));
            }
            Harness::Codex => {
                for setting in ["features.computer_use=false", "features.browser_use=false", "plugins.\"unified-computer-use@openai-bundled\".enabled=false"] {
                    assert!(command.args.iter().any(|s| s == setting));
                }
                assert!(command.args.iter().any(|s| s.starts_with("mcp_servers.cua-driver.command=")));
                assert!(command.args.iter().any(|s| s.contains("Keep my instructions") && s.contains("Bro manages browser")));
            }
            _ => {
                assert!(env(&command, "PATH").unwrap().contains("CUA Driver"));
                let file = command.args.iter().find_map(|s| s.strip_prefix("--append-system-prompt=")).map(PathBuf::from)
                    .or_else(|| command.args.windows(2).find(|s| s[0] == "--append-system-prompt").map(|s| PathBuf::from(&s[1]))).unwrap();
                assert!(std::fs::read_to_string(file).unwrap().contains("cua-driver call"));
            }
        }
    }
    assert!(!sb.home().join(".claude.json").exists());
    assert_eq!(std::fs::read_to_string(crate::paths::codex_profiles_dir().join("smol/config.toml")).unwrap(), "developer_instructions = 'Keep my instructions'\n");
}

#[test]
fn disabling_bro_tools_disables_existing_mcp_entries_and_keeps_native_tools_off() {
    let sb = setup();
    install_fake_cua(&sb);
    crate::util::atomic_write(&crate::justbrowse::extension_dir().join("manifest.json"), b"{}").unwrap();
    crate::util::atomic_write(&crate::justbrowse::install_dir().join("bridge/dist/cli.js"), b"// bridge").unwrap();
    let mut settings = crate::config::Settings::default();
    settings.automation.justbrowse = false;
    settings.automation.cua = false;
    settings.save().unwrap();
    let command = build(&spec(Harness::Codex, None, None, None), &ctx()).unwrap();
    for value in ["mcp_servers.justbrowse.enabled=false", "mcp_servers.cua-driver.enabled=false", "features.computer_use=false"] {
        assert!(command.args.iter().any(|s| s == value));
    }
    assert!(!command.args.iter().any(|s| s.starts_with("mcp_servers.justbrowse.url=") || s.starts_with("mcp_servers.cua-driver.command=")));
    let command = build(&spec(Harness::Claude, None, None, None), &ctx()).unwrap();
    assert!(command.args.contains(&"--no-chrome".into()));
    assert!(command.args.iter().any(|s| s.starts_with("--disallowedTools=") && s.contains("mcp__justbrowse") && s.contains("mcp__cua-driver")));
    assert!(!command.args.iter().any(|s| s.ends_with("cua-mcp.json") || s.ends_with("justbrowse-mcp.json")));
}

#[test]
fn pi_and_omp_get_session_scoped_justbrowse_cli_instructions() {
    let _sb = setup();
    crate::util::atomic_write(&crate::justbrowse::extension_dir().join("manifest.json"), b"{}").unwrap();
    crate::util::atomic_write(&crate::justbrowse::install_dir().join("bridge/dist/cli.js"), b"// bridge").unwrap();
    for harness in [Harness::Pi, Harness::Omp] {
        let command = build(&spec(harness, None, None, None), &ctx()).unwrap();
        let file = command.args.iter().find_map(|s| s.strip_prefix("--append-system-prompt=")).map(PathBuf::from)
            .or_else(|| command.args.windows(2).find(|s| s[0] == "--append-system-prompt").map(|s| PathBuf::from(&s[1]))).unwrap();
        let prompt = std::fs::read_to_string(file).unwrap();
        assert!(prompt.contains("bro browse") && prompt.contains("BRO_SESSION_ID"));
    }
}

#[test]
fn launch_uses_the_windows_current_settings_before_background_persistence() {
    let sb = setup();
    install_fake_cua(&sb);
    crate::util::atomic_write(&crate::justbrowse::extension_dir().join("manifest.json"), b"{}").unwrap();
    crate::util::atomic_write(&crate::justbrowse::install_dir().join("bridge/dist/cli.js"), b"// bridge").unwrap();
    let context = LaunchCtx { automation: Some(crate::automation::Settings { justbrowse: false, cua: false }), ..ctx() };
    for harness in Harness::ALL {
        let command = build(&spec(harness, None, None, None), &context).unwrap();
        assert_eq!(env(&command, "BRO_BROWSER_PROVIDER"), Some("off"));
        assert!(!command.args.iter().any(|s| s.ends_with("cua-mcp.json") || s.ends_with("justbrowse-mcp.json") || s.starts_with("mcp_servers.cua-driver.command=")));
    }
}

#[test]
fn custom_mcp_configuration_coexists_with_bro_tools_without_duplicate_transports() {
    let sb = setup();
    install_fake_cua(&sb);
    crate::util::atomic_write(&crate::justbrowse::extension_dir().join("manifest.json"), b"{}").unwrap();
    crate::util::atomic_write(&crate::justbrowse::install_dir().join("bridge/dist/cli.js"), b"// bridge").unwrap();
    let mut s = spec(Harness::Claude, None, None, None);
    s.extra_args = vec![r#"--mcp-config={"mcpServers":{"other":{"command":"other"}}}"#.into()];
    let command = build(&s, &ctx()).unwrap();
    assert!(command.args.iter().any(|s| s.ends_with("justbrowse-mcp.json")));
    assert!(command.args.iter().any(|s| s.ends_with("cua-mcp.json")));
    s.extra_args = vec![r#"--mcp-config={"mcpServers":{"justbrowse":{"command":"mine"},"cua-driver":{"command":"mine"}}}"#.into()];
    let command = build(&s, &ctx()).unwrap();
    assert!(!command.args.iter().any(|s| s.ends_with("justbrowse-mcp.json") || s.ends_with("cua-mcp.json")));
    crate::util::atomic_write(&crate::paths::codex_local_dir().join("config.toml"), b"[mcp_servers.cua-driver]\nurl='http://127.0.0.1:1234/mcp'\nenabled=false\n").unwrap();
    let command = build(&spec(Harness::Codex, None, None, None), &ctx()).unwrap();
    assert!(!command.args.iter().any(|s| s.starts_with("mcp_servers.cua-driver.")));
}

#[test]
fn agent_summary_preload_is_opt_in_and_only_wires_claude_launches() {
    let sb = setup();
    let mut context = ctx();
    let disabled = build(&spec(Harness::Claude, None, None, None), &context).unwrap();
    assert_eq!(env(&disabled, crate::agent_summaries::ENABLED), Some("0"));
    assert_eq!(env(&disabled, "BUN_OPTIONS"), None);
    assert!(!sb.bro().join("claude-preloads").exists());

    context.claude_env.set_choice(crate::claude_env::knob(crate::agent_summaries::KNOB).unwrap(), 1);
    for (profile, provider) in [(Some("claude:work"), None), (None, None), (None, Some("zai")), (None, Some("openai")), (None, Some("pool"))] {
        let command = build(&spec(Harness::Claude, profile, provider, Some("test-model")), &context).unwrap();
        assert_eq!(env(&command, crate::agent_summaries::ENABLED), Some("1"));
        let options = env(&command, "BUN_OPTIONS").unwrap();
        let file = Path::new(options.strip_prefix("--preload=").unwrap());
        assert!(file.is_absolute() && file.is_file(), "{options}");
        assert!(std::fs::read_to_string(file).unwrap().contains("[AgentSummary] Timer fired"));
        assert!(file.parent().unwrap().join("NOTICE").is_file());
    }
    for harness in [Harness::Codex, Harness::Pi, Harness::Omp] {
        let command = build(&spec(harness, None, Some("openai"), Some("test-model")), &context).unwrap();
        assert_eq!(env(&command, crate::agent_summaries::ENABLED), None);
        assert_eq!(env(&command, "BUN_OPTIONS"), None);
    }
}

#[test]
fn agent_summary_preload_preserves_options_and_disables_inherited_hooks() {
    let _sb = setup();
    // SAFETY: setup holds the shared environment lock; Sandbox restores these on drop.
    unsafe {
        std::env::set_var("BUN_OPTIONS", "--smol --preload=/user/hook.cjs");
        std::env::set_var(crate::agent_summaries::ENABLED, "1");
    }
    let mut context = ctx();
    let s = spec(Harness::Claude, None, None, None);
    let disabled = build(&s, &context).unwrap();
    assert_eq!(env(&disabled, crate::agent_summaries::ENABLED), Some("0"));
    context.claude_env.set_choice(crate::claude_env::knob(crate::agent_summaries::KNOB).unwrap(), 1);
    let command = build(&s, &context).unwrap();
    let options = env(&command, "BUN_OPTIONS").unwrap();
    assert!(options.starts_with("--smol --preload=/user/hook.cjs --preload="));

    // An explicit launch env wins over the inherited BUN_OPTIONS and stays idempotent.
    context.claude_env.extra.insert("BUN_OPTIONS".into(), options.into());
    assert_eq!(env(&build(&s, &context).unwrap(), "BUN_OPTIONS"), Some(options));
    context.claude_env.extra.insert("BUN_OPTIONS".into(), "--preload=/provider/hook.cjs".into());
    assert!(env(&build(&s, &context).unwrap(), "BUN_OPTIONS").unwrap().starts_with("--preload=/provider/hook.cjs --preload="));
}

#[test]
fn agent_summary_preload_write_failure_keeps_claude_launchable() {
    let sb = setup();
    std::fs::write(sb.bro().join("claude-preloads"), "a file blocks the cache directory").unwrap();
    let mut context = ctx();
    context.claude_env.set_choice(crate::claude_env::knob(crate::agent_summaries::KNOB).unwrap(), 1);
    let command = build(&spec(Harness::Claude, None, None, None), &context).unwrap();
    assert_eq!(env(&command, crate::agent_summaries::ENABLED), Some("0"));
    assert_eq!(env(&command, "BUN_OPTIONS"), None);
}

#[test]
fn claude_account_profile_native() {
    let _sb = setup();
    let mut s = spec(Harness::Claude, Some("claude:work"), None, Some("opus"));
    s.permission = Permission::Auto;
    s.extra_args = vec!["--verbose".into()];
    let c = build(&s, &ctx()).unwrap();
    assert!(env(&c, "CLAUDE_CONFIG_DIR").unwrap().ends_with("work"));
    for k in ["ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY", "CLAUDE_CODE_DISABLE_1M_CONTEXT"] {
        assert!(removes(&c, k), "{k}");
    }
    assert_eq!(c.args, ["--permission-mode", "auto", "--model", "opus", "--verbose"]);
    assert_eq!(c.program, "claude");
    assert_eq!(c.label, "claude · work · opus");
    assert_eq!(c.cwd, PathBuf::from("/work"));
    assert!(c.route.is_none());
}

#[test]
fn claude_local_removes_config_dir_and_skip_permissions() {
    let _sb = setup();
    let mut s = spec(Harness::Claude, Some("claude:local"), None, None);
    s.permission = Permission::Skip;
    let c = build(&s, &ctx()).unwrap();
    assert!(removes(&c, "CLAUDE_CONFIG_DIR"));
    assert!(env(&c, "CLAUDE_CONFIG_DIR").is_none());
    assert_eq!(c.args, ["--dangerously-skip-permissions"]);
    assert_eq!(c.label, "claude · local");
}

#[test]
fn claude_anthropic_provider_through_the_proxy_unchanged() {
    let _sb = setup();
    let c = build(&spec(Harness::Claude, None, Some("zai"), Some("glm-5.3")), &ctx()).unwrap();
    // bro-proxy watches its token counts and errors (see bro_proxy's context guard)
    let route = c.route.clone().unwrap();
    assert_eq!(route.upstream, "zai");
    assert_eq!(env(&c, "ANTHROPIC_BASE_URL"), Some(format!("{PROXY}/r/{}", route.route_id).as_str()));
    assert_eq!(env(&c, "ANTHROPIC_AUTH_TOKEN"), Some("tok"));
    assert!(removes(&c, "ANTHROPIC_API_KEY"));
    assert!(matches!(resolve_upstream(&route.upstream, Some("glm-5.3"), &crate::config::Config::load().unwrap()).unwrap(),
        UpstreamTarget::Anthropic { base_url, api_key: Some(k), bearer: true } if base_url == "https://api.z.ai/api/anthropic" && k == "z-key"));
    assert_eq!(env(&c, "CLAUDE_CODE_DISABLE_1M_CONTEXT"), Some("1"));
    assert_eq!(env(&c, "ENABLE_CLAUDEAI_MCP_SERVERS"), Some("false"));
    // still a third party to Claude Code: no Claude-only features switched on for it
    assert_eq!(env(&c, "ENABLE_TOOL_SEARCH"), None);
    assert_eq!(c.label, "claude · zai · glm-5.3");
    // the proxy starts when a launch needs it
    let missing = build(&spec(Harness::Claude, None, Some("zai"), Some("glm-5.3")), &LaunchCtx::default()).unwrap_err();
    assert!(missing.is::<ProxyRequired>(), "{missing:#}");
    // every Claude Code model slot is pinned, so haiku/subagent calls stay on glm
    for k in claude::MODEL_VARS {
        assert_eq!(env(&c, k), Some("glm-5.3"), "{k}");
    }
}

#[test]
fn claude_native_login_leaves_model_slots_alone() {
    let _sb = setup();
    let c = build(&spec(Harness::Claude, Some("claude:work"), None, None), &ctx()).unwrap();
    for k in claude::MODEL_VARS {
        assert!(removes(&c, k) && env(&c, k).is_none(), "{k}");
    }
    assert!(env(&c, "ENABLE_CLAUDEAI_MCP_SERVERS").is_none());
}

#[test]
fn claude_missing_key_is_an_error() {
    let _sb = setup();
    assert!(build(&spec(Harness::Claude, None, Some("groq"), None), &ctx()).is_err());
    assert!(build(&spec(Harness::Claude, None, Some("nope"), None), &ctx()).is_err());
    assert!(build(&spec(Harness::Claude, Some("claude:ghost"), None, None), &ctx()).is_err());
}

#[test]
fn claude_openai_provider_routes_through_proxy() {
    let _sb = setup();
    let c = build(&spec(Harness::Claude, None, Some("openai"), Some("gpt-4o")), &ctx()).unwrap();
    let route = c.route.clone().unwrap();
    assert_eq!(route.upstream, "openai");
    assert_eq!(route.model.as_deref(), Some("gpt-4o"));
    assert_eq!(route.route_id, route_id("openai", Some("gpt-4o")));
    assert_eq!(env(&c, "ANTHROPIC_BASE_URL").unwrap(), format!("{PROXY}/r/{}", route.route_id));
    assert_eq!(env(&c, "ANTHROPIC_AUTH_TOKEN"), Some("tok"));
    assert_eq!(env(&c, "CLAUDE_CODE_DISABLE_1M_CONTEXT"), Some("1"));
    assert!(removes(&c, "ANTHROPIC_API_KEY"));
    assert!(has_seq(&c.args, &["--model", "gpt-4o"]));
    // Without a proxy the launch is refused.
    assert!(build(&spec(Harness::Claude, None, Some("openai"), Some("gpt-4o")), &LaunchCtx::default()).is_err());
}

#[test]
fn claude_on_codex_login_and_pool() {
    let _sb = setup();
    let c = build(&spec(Harness::Claude, None, Some("codex:smol"), Some("gpt-5.3-codex")), &LaunchCtx { proxy_base: Some(PROXY.into()), proxy_token: None, route_native: false, ..Default::default() }).unwrap();
    assert_eq!(c.route.as_ref().unwrap().upstream, "codex:smol");
    assert_eq!(env(&c, "ANTHROPIC_AUTH_TOKEN"), Some("bro"));
    assert_eq!(env(&c, "CLAUDE_CODE_DISABLE_1M_CONTEXT"), Some("1"));
    // A codex profile picked as the login on the claude harness means the same thing.
    let c2 = build(&spec(Harness::Claude, Some("codex:smol"), None, Some("gpt-5.3-codex")), &ctx()).unwrap();
    assert_eq!(c2.route.unwrap().upstream, "codex:smol");

    let p = build(&spec(Harness::Claude, None, Some("pool"), None), &ctx()).unwrap();
    assert_eq!(p.route.as_ref().unwrap().upstream, "pool");
    assert!(env(&p, "CLAUDE_CODE_DISABLE_1M_CONTEXT").is_none());
    assert_eq!(p.label, "claude · pool");
}

fn write_session(dir: &Path, id: &str) {
    let f = dir.join("projects").join("F--work").join(format!("{id}.jsonl"));
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    let line = json!({"type": "user", "cwd": "F:\\work", "message": {"content": "hello"}});
    std::fs::write(&f, format!("{line}\n{}\n", json!({"pad": "x".repeat(600)}))).unwrap();
}

#[test]
fn claude_resume_same_and_cross_profile() {
    let _sb = setup();
    let id = "11111111-1111-4111-8111-111111111111";
    let work = crate::paths::claude_accounts_dir().join("work");
    write_session(&work, id);

    let mut s = spec(Harness::Claude, Some("claude:work"), None, None);
    s.resume = Some(Resume { session_id: id.into(), fork: false });
    let c = build(&s, &ctx()).unwrap();
    assert_eq!(c.args, ["--resume", id]);
    assert!(c.cleanup.is_empty());

    s.profile_id = Some("claude:other".into());
    let c = build(&s, &ctx()).unwrap();
    assert_eq!(c.args, ["--resume", id, "--fork-session"]);
    let staged = crate::paths::claude_accounts_dir().join("other").join("projects").join("F--work").join(format!("{id}.jsonl"));
    assert!(c.cleanup.contains(&staged));
    assert!(staged.exists());
    crate::sessions::cleanup_staged(&c.cleanup);
    assert!(!staged.exists());
    assert!(work.join("projects").join("F--work").join(format!("{id}.jsonl")).exists());
}

#[test]
fn codex_profile_native_and_resume() {
    let sb = setup();
    let mut s = spec(Harness::Codex, Some("codex:smol"), None, Some("gpt-5.3-codex"));
    s.permission = Permission::Skip;
    let c = build(&s, &ctx()).unwrap();
    assert!(env(&c, "CODEX_HOME").unwrap().ends_with("smol"));
    assert_eq!(c.args, ["--yolo", "--no-daemon", "--model", "gpt-5.3-codex"]);
    assert_eq!(c.label, "codex · smol · gpt-5.3-codex");

    // A rollout owned by the local login, resumed as smol → staged + fork.
    let id = "01a0ed53-d984-7ad0-badc-5b7024210c1a";
    let dir = sb.home().join(".codex").join("sessions").join("2026").join("09").join("29");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("rollout-x-{id}.jsonl")), json!({"type": "session_meta", "payload": {"id": id}}).to_string()).unwrap();
    s.permission = Permission::Default;
    s.model = None;
    s.resume = Some(Resume { session_id: id.into(), fork: false });
    let c = build(&s, &ctx()).unwrap();
    assert_eq!(c.args, ["fork", id, "--no-daemon"]);
    assert_eq!(c.cleanup.len(), 1);
    assert!(c.cleanup[0].starts_with(crate::paths::codex_profiles_dir().join("smol")));
    crate::sessions::cleanup_staged(&c.cleanup);

    s.profile_id = Some("codex:local".into());
    let c = build(&s, &ctx()).unwrap();
    assert_eq!(c.args, ["resume", id, "--no-daemon"]);
    assert!(c.cleanup.is_empty());

    s.resume.as_mut().unwrap().fork = true;
    let c = build(&s, &ctx()).unwrap();
    assert_eq!(c.args, ["fork", id, "--no-daemon"]);

    s.permission = Permission::Skip;
    s.model = Some("gpt-5.3-codex".into());
    s.extra_args = vec!["--no-daemon".into(), "--no-alt-screen".into(), "continue".into()];
    for (fork, verb) in [(false, "resume"), (true, "fork")] {
        s.resume.as_mut().unwrap().fork = fork;
        assert_eq!(build(&s, &ctx()).unwrap().args, [verb, id, "--yolo", "--model", "gpt-5.3-codex", "--no-daemon", "--no-alt-screen", "continue"]);
    }
}

#[test]
fn codex_runs_in_process_for_every_route_without_duplicating_user_flags() {
    let _sb = setup();
    for (profile, provider) in [
        (None, None),
        (Some("codex:smol"), None),
        (None, Some("openai")),
        (None, Some("zai")),
        (None, Some("pool")),
        (Some("claude:work"), None),
    ] {
        let mut s = spec(Harness::Codex, profile, provider, None);
        for extra in [vec![], vec!["--no-daemon".into(), "--no-alt-screen".into()]] {
            s.extra_args = extra.clone();
            let c = build(&s, &ctx()).unwrap();
            assert_eq!(c.args.iter().filter(|a| *a == "--no-daemon").count(), 1, "{profile:?} / {provider:?}: {:?}", c.args);
            assert!(c.args.ends_with(&extra));
        }
    }

    let mut s = spec(Harness::Codex, None, None, None);
    s.extra_args = vec!["--".into(), "--no-daemon".into()];
    assert_eq!(build(&s, &ctx()).unwrap().args, ["--no-daemon", "--", "--no-daemon"]);
}

#[test]
fn codex_openai_provider_through_the_proxy_unchanged() {
    let _sb = setup();
    let c = build(&spec(Harness::Codex, None, Some("openai"), Some("gpt-4o")), &ctx()).unwrap();
    let route = c.route.clone().unwrap();
    assert_eq!(route.upstream, "openai+responses");
    assert!(has_seq(&c.args, &["-c", "model_provider=\"bro\""]));
    assert!(has_seq(&c.args, &["-c", "model_providers.bro.name=\"bro-proxy (openai)\""]));
    assert!(has_seq(&c.args, &["-c", &format!("model_providers.bro.base_url=\"{PROXY}/r/{}/v1\"", route.route_id)]));
    assert!(has_seq(&c.args, &["-c", "model_providers.bro.wire_api=\"responses\""]));
    assert!(has_seq(&c.args, &["-c", "model_providers.bro.env_key=\"BRO_PROVIDER_API_KEY\""]));
    assert_eq!(env(&c, "BRO_PROVIDER_API_KEY"), Some("tok"));
    // the proxy relays it to the provider's own Responses endpoint, with the provider's key
    assert!(matches!(resolve_upstream(&route.upstream, Some("gpt-4o"), &crate::config::Config::load().unwrap()).unwrap(),
        UpstreamTarget::OpenAiResponses { base_url, api_key: Some(k) } if base_url == "https://api.openai.com/v1" && k == "o-key"));
}

#[test]
fn meta_muse_runs_claude_and_codex_through_the_proxy_with_its_settings() {
    let _sb = setup();
    let c = build(&spec(Harness::Claude, None, Some("meta"), Some("muse-wonder-1.0")), &ctx()).unwrap();
    assert_eq!(c.route.clone().unwrap().upstream, "meta");
    assert_eq!(env(&c, "ANTHROPIC_AUTH_TOKEN"), Some("tok"));
    assert_eq!(env(&c, "ENABLE_TOOL_SEARCH"), Some("true"));
    assert_eq!(env(&c, "CLAUDE_CODE_DISABLE_1M_CONTEXT"), None);
    for k in claude::MODEL_VARS {
        assert_eq!(env(&c, k), Some("muse-wonder-1.0"), "{k}");
    }
    // its real window, and compaction well before the end of it
    assert_eq!(env(&c, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"), Some("1048576"));
    assert_eq!(env(&c, "CLAUDE_CODE_AUTO_COMPACT_WINDOW"), Some("723000"));

    let mut s = spec(Harness::Codex, None, Some("meta"), Some("muse-wonder-1.0"));
    s.extra_args = vec!["-c".into(), "model_reasoning_effort=\"low\"".into()];
    let c = build(&s, &ctx()).unwrap();
    let route = c.route.clone().unwrap();
    assert_eq!(route.upstream, "meta+responses");
    assert!(matches!(resolve_upstream(&route.upstream, None, &crate::config::Config::load().unwrap()).unwrap(),
        UpstreamTarget::OpenAiResponses { base_url, .. } if base_url == "https://api.meta.ai/v1"));
    assert_eq!(env(&c, "BRO_PROVIDER_API_KEY"), Some("tok"));
    assert!(has_seq(&c.args, &["-c", "model_providers.bro.wire_api=\"responses\""]));
    for setting in [
        "model_reasoning_effort=\"high\"",
        "model_reasoning_summary=\"auto\"",
        "model_context_window=1048576",
        "model_supports_reasoning_summaries=true",
        "model_auto_compact_token_limit=690000",
        // ChatGPT's connector tools stay home: they'd take 90k of every request
        "features.apps=false",
    ] {
        assert!(has_seq(&c.args, &["-c", setting]), "{setting}");
    }
    let at = |want: &str| c.args.iter().position(|a| a == want).unwrap();
    assert!(at("model_reasoning_effort=\"high\"") < at("model_reasoning_effort=\"low\""), "your own -c wins");

    // your own -c can bring them back
    let mut s = spec(Harness::Codex, None, Some("meta"), Some("muse-wonder-1.0"));
    s.extra_args = vec!["-c".into(), "features.apps=true".into()];
    let c = build(&s, &ctx()).unwrap();
    let at = |want: &str| c.args.iter().position(|a| a == want).unwrap();
    assert!(at("features.apps=false") < at("features.apps=true"));
}

#[test]
fn compaction_leaves_room_and_stops_at_the_ceiling() {
    use crate::catalogue::compact_limit;
    assert_eq!(compact_limit(1_048_576), 690_000);
    assert_eq!(compact_limit(200_000), 170_000);
    assert_eq!(compact_limit(64_000), 64_000 - 16_384);
    // a 200k model on Claude Code: compacts at its usual ~167k, not past the window
    let _sb = setup();
    let c = build(&spec(Harness::Claude, None, Some("openrouter"), Some("z-ai/glm-5.3")), &ctx()).unwrap();
    if let Some(w) = env(&c, "CLAUDE_CODE_MAX_CONTEXT_TOKENS") {
        let w: u64 = w.parse().unwrap();
        let compact: u64 = env(&c, "CLAUDE_CODE_AUTO_COMPACT_WINDOW").unwrap().parse().unwrap();
        assert!(compact <= w, "{compact} > {w}");
    }
}

#[test]
fn learned_windows_only_ever_shrink() {
    let _sb = setup();
    use crate::catalogue::{KnownLimits, context_window_for, learn_context_window};
    assert!(learn_context_window("acme/new-model", 131_072).unwrap());
    assert_eq!(KnownLimits::load().get("acme/new-model", None).context, Some(131_072));
    // a larger number later doesn't undo it; a smaller one does
    assert!(!learn_context_window("acme/new-model", 262_144).unwrap());
    assert!(learn_context_window("ACME/new-model", 65_536).unwrap());
    assert_eq!(context_window_for("acme/new-model"), Some(65_536));
    // a provider that lists more than the error said still gets the error's number
    let listed = crate::catalogue::Limits { context: Some(1_048_576), max_output: None };
    assert_eq!(KnownLimits::load().get("acme/new-model", Some(listed)).context, Some(65_536));
    assert!(!learn_context_window("", 100_000).unwrap());
    assert!(!learn_context_window("x", 12).unwrap());
}

#[test]
fn codex_on_claude_login_and_anthropic_provider_via_proxy() {
    let _sb = setup();
    let c = build(&spec(Harness::Codex, Some("claude:work"), None, Some("claude-opus-5")), &ctx()).unwrap();
    let route = c.route.clone().unwrap();
    assert_eq!(route.upstream, "claude:work");
    let base = format!("model_providers.bro.base_url=\"{PROXY}/r/{}/v1\"", route.route_id);
    assert!(has_seq(&c.args, &["-c", &base]));
    assert!(has_seq(&c.args, &["-c", "model_providers.bro.wire_api=\"responses\""]));
    assert_eq!(env(&c, "BRO_PROVIDER_API_KEY"), Some("tok"));

    let z = build(&spec(Harness::Codex, None, Some("zai"), Some("glm-5.3")), &ctx()).unwrap();
    assert_eq!(z.route.unwrap().upstream, "zai");
}

#[test]
fn pi_openai_provider_writes_models_json() {
    let sb = setup();
    let c = build(&spec(Harness::Pi, None, Some("openai"), None), &ctx()).unwrap();
    assert_eq!(c.args, ["--provider", "bro-openai", "--model", "gpt-4o"]);
    assert_eq!(env(&c, pi::PI_KEY_ENV), Some("o-key"));
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(sb.home().join(".pi").join("agent").join("models.json")).unwrap()).unwrap();
    let entry = &cfg["providers"]["bro-openai"];
    assert_eq!(entry["baseUrl"], "https://api.openai.com/v1");
    assert_eq!(entry["api"], "openai-completions");
    assert_eq!(entry["apiKey"], pi::PI_KEY_ENV);
    assert_eq!(entry["models"][0]["id"], "gpt-4o");
    assert_eq!(c.label, "pi · openai");
}

#[test]
fn pi_on_claude_login_via_proxy_preserves_other_providers() {
    let sb = setup();
    let path = sb.home().join(".pi").join("agent").join("models.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"providers":{"mine":{"api":"x"}},"other":1}"#).unwrap();
    let c = build(&spec(Harness::Pi, Some("claude:work"), None, Some("claude-opus-5")), &ctx()).unwrap();
    let route = c.route.clone().unwrap();
    assert_eq!(route.upstream, "claude:work");
    assert_eq!(c.args, ["--provider", "bro-proxy-claude-work", "--model", "claude-opus-5"]);
    assert_eq!(env(&c, pi::PI_KEY_ENV), Some("tok"));
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(cfg["other"], 1);
    assert_eq!(cfg["providers"]["mine"]["api"], "x");
    let entry = &cfg["providers"]["bro-proxy-claude-work"];
    assert_eq!(entry["api"], "anthropic-messages");
    assert_eq!(entry["baseUrl"], format!("{PROXY}/r/{}", route.route_id));
    // Invalid JSON is reported, not overwritten.
    std::fs::write(&path, "{ nope").unwrap();
    assert!(build(&spec(Harness::Pi, None, Some("openai"), None), &ctx()).is_err());
}

#[test]
fn omp_anthropic_provider_and_codex_login() {
    let sb = setup();
    let mut s = spec(Harness::Omp, None, Some("zai"), Some("glm-5.3"));
    s.permission = Permission::Skip;
    let c = build(&s, &ctx()).unwrap();
    assert_eq!(c.args, ["--yolo", "--model", "zai/glm-5.3"]);
    let yml = std::fs::read_to_string(sb.home().join(".omp").join("agent").join("models.yml")).unwrap();
    assert!(yml.starts_with("providers:\n  zai:\n"));
    assert!(yml.contains("    api: anthropic-messages\n"));
    assert!(yml.contains("    apiKey: \"z-key\"\n"));
    assert!(yml.contains("    disableStrictTools: true\n"));

    let c = build(&spec(Harness::Omp, Some("codex:smol"), None, Some("gpt-5.3-codex")), &ctx()).unwrap();
    assert_eq!(c.route.as_ref().unwrap().upstream, "codex:smol");
    assert_eq!(c.args, ["--model", "proxy-codex-smol/gpt-5.3-codex"]);
    let yml = std::fs::read_to_string(sb.home().join(".omp").join("agent").join("models.yml")).unwrap();
    assert!(yml.contains("  zai:\n") && yml.contains("  proxy-codex-smol:\n"));
}

#[test]
fn pi_native_uses_pis_own_login() {
    let _sb = setup();
    let c = build(&spec(Harness::Pi, None, None, Some("some-model")), &ctx()).unwrap();
    assert_eq!(c.args, ["--model", "some-model"]);
    assert!(c.route.is_none());
    let a = build(&spec(Harness::Pi, None, Some("anthropic"), Some("claude-opus-5")), &ctx()).unwrap();
    assert_eq!(a.args, ["--provider", "anthropic", "--model", "claude-opus-5"]);
}

#[test]
fn trim_routes_native_logins_through_the_proxy_as_themselves() {
    let _sb = setup();
    let trim = LaunchCtx { route_native: true, ..ctx() };

    // Claude account: same CLAUDE_CONFIG_DIR (transcripts stay put), backend = proxy route
    // whose upstream is the same login, no model pinning (first-party models).
    let c = build(&spec(Harness::Claude, Some("claude:work"), None, Some("opus")), &trim).unwrap();
    assert!(env(&c, "CLAUDE_CONFIG_DIR").unwrap().ends_with("work"));
    let route = c.route.clone().expect("routed through the proxy");
    assert_eq!(route.upstream, "claude:work");
    assert_eq!(env(&c, "ANTHROPIC_BASE_URL"), Some(format!("{PROXY}/r/{}", route.route_id).as_str()));
    assert_eq!(env(&c, "ANTHROPIC_AUTH_TOKEN"), Some("tok"));
    assert!(removes(&c, "ANTHROPIC_API_KEY"));
    assert!(env(&c, "CLAUDE_CODE_DISABLE_1M_CONTEXT").is_none(), "Anthropic upstream keeps 1M context");
    assert!(env(&c, "ANTHROPIC_DEFAULT_HAIKU_MODEL").is_none(), "background model slots stay Claude's own");
    assert_eq!(c.label, "claude · work · opus");
    assert!(matches!(resolve_upstream(&route.upstream, None, &crate::config::Config::default()).unwrap(),
        UpstreamTarget::ClaudeOAuth { config_dir } if config_dir.ends_with("work")));

    // The local login routes as claude:local.
    let c = build(&spec(Harness::Claude, Some("claude:local"), None, None), &trim).unwrap();
    assert_eq!(c.route.unwrap().upstream, "claude:local");

    // Codex login → ChatGPT backend through the proxy, same CODEX_HOME.
    let c = build(&spec(Harness::Codex, Some("codex:smol"), None, None), &trim).unwrap();
    assert!(env(&c, "CODEX_HOME").unwrap().ends_with("smol"));
    let route = c.route.clone().unwrap();
    assert_eq!(route.upstream, "codex:smol");
    assert!(has_seq(&c.args, &["-c", &format!("model_providers.bro.base_url=\"{PROXY}/r/{}/v1\"", route.route_id)]));
    assert_eq!(env(&c, "BRO_PROVIDER_API_KEY"), Some("tok"));

    // Provider launches go through the proxy either way (its context guard); non-trim native
    // launches are unchanged, and without a running proxy the native route quietly stays direct.
    let z = build(&spec(Harness::Claude, None, Some("zai"), Some("glm-5.3")), &trim).unwrap();
    assert_eq!(z.route.unwrap().upstream, "zai");
    assert!(build(&spec(Harness::Claude, Some("claude:work"), None, None), &ctx()).unwrap().route.is_none());
    let no_proxy = LaunchCtx { route_native: true, ..LaunchCtx::default() };
    assert!(build(&spec(Harness::Claude, Some("claude:work"), None, None), &no_proxy).unwrap().route.is_none());
    assert!(build(&spec(Harness::Codex, Some("codex:smol"), None, None), &no_proxy).unwrap().route.is_none());
}

#[test]
fn browser_additions_follow_the_route() {
    let _sb = setup();
    let root = crate::browser::browser_root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("state.json"), r#"{"enabled":true,"backend":"claude","owner":"local"}"#).unwrap();
    let mut s = spec(Harness::Claude, Some("claude:local"), None, None);
    s.browser = BrowserMode::Auto;
    assert_eq!(build(&s, &ctx()).unwrap().args, ["--chrome"]);
    s.provider_id = Some("zai".into());
    let c = build(&s, &ctx()).unwrap();
    assert_eq!(c.args[0], "--mcp-config");
    // An explicit --no-chrome wins.
    s.extra_args = vec!["--no-chrome".into()];
    assert_eq!(build(&s, &ctx()).unwrap().args, ["--no-chrome"]);
}

#[test]
fn account_profiles_share_the_root_skills_and_mcp_servers() {
    let sb = setup();
    let root_skill = crate::paths::claude_local_dir().join("skills").join("mine");
    std::fs::create_dir_all(&root_skill).unwrap();
    std::fs::write(root_skill.join("SKILL.md"), "x").unwrap();
    std::fs::write(sb.home().join(".claude.json"), json!({ "mcpServers": { "pw": { "type": "stdio", "command": "pw" } } }).to_string()).unwrap();

    let mut s = spec(Harness::Claude, Some("claude:work"), None, None);
    s.extra_args = vec!["hello".into()];
    let c = build(&s, &ctx()).unwrap();
    let account = Path::new(env(&c, "CLAUDE_CONFIG_DIR").unwrap());
    assert!(account.join("skills").join("mine").join("SKILL.md").is_file());
    let cfg = crate::claude_shared::shared_mcp_path(account);
    assert_eq!(c.args, ["hello", "--mcp-config", &cfg.to_string_lossy()]);
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    assert_eq!(doc["mcpServers"]["pw"]["command"], "pw");

    s.extra_args = vec!["--".into(), "hello".into()];
    assert_eq!(build(&s, &ctx()).unwrap().args[0], "--mcp-config");
    s.extra_args = vec!["--strict-mcp-config".into()];
    assert_eq!(build(&s, &ctx()).unwrap().args, ["--strict-mcp-config"]);
    // The machine's own login already has them.
    assert!(build(&spec(Harness::Claude, Some("claude:local"), None, None), &ctx()).unwrap().args.is_empty());
}

#[cfg(windows)]
#[test]
fn cmd_shims_run_through_cmd_exe() {
    let sb = setup();
    let bin = sb.home().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("claude.cmd"), "@echo off").unwrap();
    let c = build(&spec(Harness::Claude, None, None, Some("opus")), &ctx()).unwrap();
    assert_eq!(c.program, "cmd.exe");
    assert_eq!(c.args[0], "/c");
    assert!(c.args[1].to_lowercase().ends_with("claude.cmd"));
    assert_eq!(&c.args[2..], ["--model", "opus"]);
    assert!(crate::util::same_path(&which("claude").unwrap(), &bin.join("claude.cmd")));
}

#[test]
fn upstream_resolution() {
    let _sb = setup();
    let cfg = crate::config::Config::load().unwrap();
    match resolve_upstream("openai", None, &cfg).unwrap() {
        UpstreamTarget::OpenAiChat { base_url, api_key } => {
            assert_eq!(base_url, "https://api.openai.com/v1");
            assert_eq!(api_key.as_deref(), Some("o-key"));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(resolve_upstream("zai", None, &cfg).unwrap(), UpstreamTarget::Anthropic { bearer: true, .. }));
    assert!(matches!(resolve_upstream("claude:work", None, &cfg).unwrap(), UpstreamTarget::ClaudeOAuth { .. }));
    assert!(matches!(resolve_upstream("codex:smol", None, &cfg).unwrap(), UpstreamTarget::ChatGptCodex { .. }));
    match resolve_upstream("pool", None, &cfg).unwrap() {
        UpstreamTarget::ClaudePool { config_dirs } => assert_eq!(config_dirs.len(), 2),
        other => panic!("{other:?}"),
    }
    assert_ne!(route_id("a", Some("m")), route_id("a", None));
    assert_eq!(route_id("a", Some("m")), route_id("a", Some("m")));
}

#[test]
fn launches_install_the_bro_open_skill_in_the_harness_home() {
    let _sb = setup();
    let c = build(&spec(Harness::Claude, Some("claude:work"), None, None), &ctx()).unwrap();
    let claude_home = Path::new(env(&c, "CLAUDE_CONFIG_DIR").unwrap());
    assert!(crate::skills::bro_open_skill_path(claude_home).is_file());
    build(&spec(Harness::Claude, Some("claude:local"), None, None), &ctx()).unwrap();
    assert!(crate::skills::bro_open_skill_path(&crate::paths::claude_local_dir()).is_file());
    let c = build(&spec(Harness::Codex, Some("codex:smol"), None, None), &ctx()).unwrap();
    let codex_home = Path::new(env(&c, "CODEX_HOME").unwrap());
    assert!(crate::skills::bro_open_skill_path(codex_home).is_file());
}

#[test]
fn bro_open_off_and_watched_repo_skills_reach_the_harness_home() {
    let _sb = setup();
    // a watched repo bro already cloned, one of its skills installed everywhere (in ~/.claude), the other not
    let repo = "t3dotgg/tstack";
    let clone = crate::skill_repos::cache_dir(repo);
    std::fs::create_dir_all(clone.join(".git")).unwrap();
    for name in ["council", "full-send"] {
        std::fs::create_dir_all(clone.join("skills").join(name)).unwrap();
        std::fs::write(clone.join("skills").join(name).join("SKILL.md"), format!("---\nname: {name}\n---\n")).unwrap();
    }
    let installed = crate::paths::claude_local_dir().join("skills").join("council");
    std::fs::create_dir_all(&installed).unwrap();
    std::fs::write(installed.join("SKILL.md"), "---\nname: council\n---\n").unwrap();
    std::fs::write(installed.join(".bro-managed"), format!("written by bro from {repo}; …\n")).unwrap();
    let ctx = LaunchCtx { bro_open_off: true, skill_repos: vec![repo.into()], ..ctx() };
    let c = build(&spec(Harness::Codex, Some("codex:smol"), None, None), &ctx).unwrap();
    let codex_home = Path::new(env(&c, "CODEX_HOME").unwrap());
    assert!(!crate::skills::bro_open_skill_path(codex_home).exists());
    assert!(codex_home.join("skills").join("council").join("SKILL.md").is_file());
    assert!(!codex_home.join("skills").join("full-send").exists(), "watched but not installed: it stays out");
    let c = build(&spec(Harness::Claude, Some("claude:work"), None, None), &ctx).unwrap();
    let claude_home = Path::new(env(&c, "CLAUDE_CONFIG_DIR").unwrap());
    assert!(!crate::skills::bro_open_skill_path(claude_home).exists());
    assert!(claude_home.join("skills").join("council").join("SKILL.md").is_file());
}

#[test]
fn claude_env_preset_applies_and_provider_env_wins() {
    let _sb = setup();
    let mut ctx = ctx();
    ctx.claude_env.use_preset("private");
    ctx.claude_env.extra.insert("CLAUDE_CODE_DISABLE_1M_CONTEXT".into(), "0".into());
    let c = build(&spec(Harness::Claude, Some("claude:work"), None, None), &ctx).unwrap();
    assert_eq!(env(&c, "DISABLE_TELEMETRY"), Some("1"));
    assert!(env(&c, "ENABLE_TOOL_SEARCH").is_none(), "direct login: Claude Code keeps tool search itself");
    // Backend vars the launch already decided aren't overridden by `extra`.
    let z = build(&spec(Harness::Claude, None, Some("zai"), Some("glm-5.3")), &ctx).unwrap();
    assert_eq!(env(&z, "CLAUDE_CODE_DISABLE_1M_CONTEXT"), Some("1"));
    assert!(env(&z, "ENABLE_TOOL_SEARCH").is_none());
    // Through the proxy to a Claude upstream, tool search is turned back on; not for OpenAI upstreams.
    let p = build(&spec(Harness::Claude, None, Some("pool"), None), &ctx).unwrap();
    assert_eq!(env(&p, "ENABLE_TOOL_SEARCH"), Some("true"));
    let o = build(&spec(Harness::Claude, None, Some("openai"), Some("gpt-4o")), &ctx).unwrap();
    assert!(env(&o, "ENABLE_TOOL_SEARCH").is_none());
    assert_eq!(env(&o, "DISABLE_TELEMETRY"), Some("1"));
}

fn caveman_ctx(level: crate::caveman::Level) -> LaunchCtx {
    let mut c = ctx();
    c.caveman.level = level;
    c.caveman.set_on(true);
    c
}

/// The value after `flag`.
fn arg_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

#[test]
fn caveman_off_changes_nothing() {
    let _sb = setup();
    let c = build(&spec(Harness::Claude, None, None, None), &ctx()).unwrap();
    assert!(c.caveman.is_none());
    assert!(!c.args.iter().any(|a| a == "--append-system-prompt-file" || a == "--settings"), "{:?}", c.args);
    assert!(env(&c, "CAVEMAN_DEFAULT_MODE").is_none());
}

#[test]
fn claude_runs_fullscreen_in_focus_view_without_tips_unless_turned_off() {
    let _sb = setup();
    let mut cx = ctx();
    cx.claude_env = Default::default();
    let c = build(&spec(Harness::Claude, None, None, None), &cx).unwrap();
    assert_eq!(env(&c, "CLAUDE_CODE_NO_FLICKER"), Some("1"));
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(arg_after(&c.args, "--settings").unwrap()).unwrap()).unwrap();
    assert_eq!(
        settings,
        serde_json::json!({ "viewMode": "focus", "attribution": { "commit": "", "pr": "" }, "includeCoAuthoredBy": false, "spinnerTipsEnabled": false }),
        "caveman off: no hooks"
    );
    let c = build(&spec(Harness::Claude, None, None, None), &ctx()).unwrap();
    assert!(c.args.iter().all(|a| a != "--settings"), "{:?}", c.args);
    assert_eq!(env(&c, "CLAUDE_CODE_NO_FLICKER"), Some("1"));
}

#[test]
fn claude_leaves_out_coauthor_lines_in_the_launch_and_the_logins_own_settings_until_turned_back_on() {
    let _sb = setup();
    let work = crate::paths::claude_accounts_dir().join("work");
    std::fs::write(work.join("settings.json"), r#"{"model":"opus"}"#).unwrap();
    let mut cx = ctx();
    cx.claude_env = Default::default();
    let c = build(&spec(Harness::Claude, Some("claude:work"), None, None), &cx).unwrap();
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(arg_after(&c.args, "--settings").unwrap()).unwrap()).unwrap();
    assert_eq!(settings["attribution"], serde_json::json!({ "commit": "", "pr": "" }));
    assert_eq!(settings["includeCoAuthoredBy"], false);
    // sessions started outside bro read the login's own file
    let own: Value = serde_json::from_str(&std::fs::read_to_string(work.join("settings.json")).unwrap()).unwrap();
    assert_eq!(own, serde_json::json!({ "model": "opus", "attribution": { "commit": "", "pr": "" }, "includeCoAuthoredBy": false }));
    // Claude's default again: bro takes out what it put in
    build(&spec(Harness::Claude, Some("claude:work"), None, None), &ctx()).unwrap();
    let own: Value = serde_json::from_str(&std::fs::read_to_string(work.join("settings.json")).unwrap()).unwrap();
    assert_eq!(own, serde_json::json!({ "model": "opus" }));
}

#[test]
fn caveman_claude_gets_rules_hooks_and_quiets_the_plugin() {
    let _sb = setup();
    let mut cx = caveman_ctx(crate::caveman::Level::Ultracave);
    cx.claude_env = Default::default();
    let c = build(&spec(Harness::Claude, None, None, None), &cx).unwrap();
    assert_eq!(c.caveman, Some(crate::caveman::Level::Ultracave));
    let prompt = arg_after(&c.args, "--append-system-prompt-file").unwrap();
    assert_eq!(std::fs::read_to_string(prompt).unwrap(), crate::caveman::Level::Ultracave.rules());
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(arg_after(&c.args, "--settings").unwrap()).unwrap()).unwrap();
    assert!(settings["hooks"]["SubagentStart"].is_array());
    assert_eq!(settings["viewMode"], "focus", "one --settings file carries both");
    assert_eq!(env(&c, "CAVEMAN_DEFAULT_MODE"), Some("off"));
}

#[test]
fn caveman_merges_with_other_prompt_files() {
    let sb = setup();
    let mine = sb.home().join("mine.md");
    std::fs::write(&mine, "MY RULES").unwrap();
    let mut s = spec(Harness::Claude, None, None, None);
    s.extra_args = vec!["--append-system-prompt-file".into(), mine.to_string_lossy().into_owned(), "--".into(), "--append-system-prompt-file".into()];
    let c = build(&s, &caveman_ctx(crate::caveman::Level::Caveman)).unwrap();
    let dashdash = c.args.iter().position(|a| a == "--").unwrap();
    let flags: Vec<usize> = c.args.iter().enumerate().filter(|(_, a)| *a == "--append-system-prompt-file").map(|(i, _)| i).collect();
    assert_eq!(flags.len(), 2, "one merged flag, plus the prompt text after -- left alone: {:?}", c.args);
    assert!(flags[0] < dashdash && flags[1] > dashdash);
    let merged = std::fs::read_to_string(&c.args[flags[0] + 1]).unwrap();
    assert!(merged.starts_with("MY RULES\n\n# Caveman mode"), "{merged}");

    // Without caveman, a single file of yours passes through untouched.
    let c = build(&s, &ctx()).unwrap();
    assert_eq!(arg_after(&c.args, "--append-system-prompt-file"), Some(mine.to_string_lossy().as_ref()));
}

#[test]
fn caveman_respects_your_own_settings_flag() {
    let _sb = setup();
    let mut s = spec(Harness::Claude, None, None, None);
    s.extra_args = vec!["--settings".into(), "mine.json".into()];
    let c = build(&s, &caveman_ctx(crate::caveman::Level::Caveman)).unwrap();
    assert_eq!(c.args.iter().filter(|a| *a == "--settings").count(), 1);
    assert!(c.caveman.is_some(), "the system prompt still carries it");
}

#[test]
fn caveman_resume_with_it_off_says_so() {
    let _sb = setup();
    let mut c = ctx();
    c.caveman.used = true;
    let mut s = spec(Harness::Claude, None, None, None);
    assert!(build(&s, &c).unwrap().args.iter().all(|a| a != "--settings"), "fresh session: nothing to undo");
    s.resume = Some(Resume { session_id: "abc".into(), fork: false });
    let cmd = build(&s, &c).unwrap();
    let settings = std::fs::read_to_string(arg_after(&cmd.args, "--settings").unwrap()).unwrap();
    assert!(settings.contains("resume-off.json"), "{settings}");
    assert!(cmd.caveman.is_none());
}

#[test]
fn caveman_codex_keeps_your_developer_instructions() {
    let _sb = setup();
    let home = crate::paths::codex_local_dir();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("config.toml"), "developer_instructions = \"Use tabs.\"\n").unwrap();
    let c = build(&spec(Harness::Codex, None, None, None), &caveman_ctx(crate::caveman::Level::Caveman)).unwrap();
    let v = c.args.iter().find_map(|a| a.strip_prefix("developer_instructions=")).unwrap();
    let parsed: toml::Table = format!("v = {v}").parse().unwrap();
    let text = parsed["v"].as_str().unwrap();
    assert!(text.starts_with("Use tabs.\n\n# Caveman mode"), "{text}");
    assert_eq!(c.caveman, Some(crate::caveman::Level::Caveman));
}

#[test]
fn caveman_pi_and_omp_append_the_rules_file() {
    let _sb = setup();
    let c = build(&spec(Harness::Pi, None, None, None), &caveman_ctx(crate::caveman::Level::Megacave)).unwrap();
    let f = arg_after(&c.args, "--append-system-prompt").unwrap();
    assert!(f.ends_with("megacave.md"), "{f}");
    let c = build(&spec(Harness::Omp, None, None, None), &caveman_ctx(crate::caveman::Level::Caveman)).unwrap();
    assert!(c.args.iter().any(|a| a.starts_with("--append-system-prompt=") && a.ends_with("caveman.md")), "{:?}", c.args);
}

fn orchestrator_ctx() -> LaunchCtx {
    LaunchCtx { bridge_url: Some("http://127.0.0.1:7357".into()), ..ctx() }
}

fn orchestrator(harness: Harness) -> LaunchSpec {
    LaunchSpec { orchestrator: true, cwd: crate::orchestrator::workspace(), ..spec(harness, None, None, None) }
}

#[test]
fn orchestrator_needs_the_bridge() {
    let _sb = setup();
    let e = build(&orchestrator(Harness::Claude), &ctx()).unwrap_err();
    assert!(format!("{e:#}").contains("bridge"), "{e:#}");
}

#[test]
fn project_orchestrators_keep_the_selected_working_directory_and_scope_instructions() {
    let _sb = setup();
    let tmp = tempfile::tempdir().unwrap();
    for harness in Harness::ALL {
        let launch = LaunchSpec { cwd: tmp.path().to_path_buf(), ..orchestrator(harness) };
        let command = build(&launch, &orchestrator_ctx()).unwrap();
        assert_eq!(command.cwd, tmp.path());
        assert_eq!(env(&command, "BRO_ORCHESTRATOR"), Some("1"));
        let prompt = crate::orchestrator::scoped_prompt(harness, &launch.cwd);
        assert!(prompt.contains(&format!("Your project path is {}", tmp.path().display())));
        assert!(prompt.contains("open_orchestrator") && prompt.contains("BRO_SESSION_ID"));
        assert!(!prompt.contains("You are Orchestrator, the root coordinator."));
    }
    let global = crate::orchestrator::scoped_prompt(Harness::Codex, &crate::orchestrator::workspace());
    assert!(global.contains("You are Orchestrator, the root coordinator."));
    assert!(global.contains("exact harness, login") && global.contains("provider, model"));
    let project_file = crate::orchestrator::write_scoped_prompt(Harness::Claude, tmp.path()).unwrap();
    let global_file = crate::orchestrator::write_scoped_prompt(Harness::Claude, &crate::orchestrator::workspace()).unwrap();
    assert_ne!(project_file, global_file, "parallel launches keep separate scope instructions");
    assert!(std::fs::read_to_string(project_file).unwrap().contains("Your project path is"));
}

#[test]
fn orchestrator_claude_gets_prompt_skill_and_mcp() {
    let _sb = setup();
    let c = build(&orchestrator(Harness::Claude), &orchestrator_ctx()).unwrap();
    assert_eq!(env(&c, "BRO_ORCHESTRATOR"), Some("1"));
    assert_eq!(c.cwd, crate::orchestrator::workspace(), "runs in ~/orchestrator, not the project");
    assert!(c.cwd.is_dir() && c.cwd.ends_with("orchestrator"));
    assert!(c.label.starts_with("orchestrator · claude"), "{}", c.label);
    let prompt = std::fs::read_to_string(arg_after(&c.args, "--append-system-prompt-file").unwrap()).unwrap();
    assert!(prompt.contains("You are the bro orchestrator") && prompt.contains("mcp__bro__"), "{prompt}");
    let mcp: Value = serde_json::from_str(&std::fs::read_to_string(arg_after(&c.args, "--mcp-config").unwrap()).unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["bro"]["url"], "http://127.0.0.1:7357/mcp");
    assert_eq!(arg_after(&c.args, "--allowedTools"), Some("mcp__bro"));
    assert!(crate::orchestrator::skill_path(&crate::paths::claude_local_dir()).is_file());
    // the variadic options come last, after every other option
    let mcp_at = c.args.iter().position(|a| a == "--mcp-config").unwrap();
    assert!(c.args[..mcp_at].iter().any(|a| a == "--append-system-prompt-file"));

    // A plain launch gets none of it.
    let c = build(&spec(Harness::Claude, None, None, None), &orchestrator_ctx()).unwrap();
    assert!(env(&c, "BRO_ORCHESTRATOR").is_none() && !c.args.iter().any(|a| a == "--mcp-config"), "{:?}", c.args);
}

#[test]
fn orchestrator_claude_merges_with_caveman() {
    let _sb = setup();
    let mut cx = caveman_ctx(crate::caveman::Level::Caveman);
    cx.bridge_url = Some("http://127.0.0.1:7357".into());
    let c = build(&orchestrator(Harness::Claude), &cx).unwrap();
    assert_eq!(c.args.iter().filter(|a| *a == "--append-system-prompt-file").count(), 1, "{:?}", c.args);
    let merged = std::fs::read_to_string(arg_after(&c.args, "--append-system-prompt-file").unwrap()).unwrap();
    assert!(merged.contains("You are the bro orchestrator") && merged.contains("# Caveman mode"), "{merged}");
}

#[test]
fn orchestrator_codex_gets_mcp_server_and_instructions() {
    let _sb = setup();
    let home = crate::paths::codex_local_dir();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("config.toml"), "developer_instructions = \"Use tabs.\"\n").unwrap();
    let mut cx = caveman_ctx(crate::caveman::Level::Caveman);
    cx.bridge_url = Some("http://127.0.0.1:7357/".into());
    let c = build(&orchestrator(Harness::Codex), &cx).unwrap();
    assert!(has_seq(&c.args, &["-c", "mcp_servers.bro.url=\"http://127.0.0.1:7357/mcp\""]), "{:?}", c.args);
    let all: Vec<&String> = c.args.iter().filter(|a| a.starts_with("developer_instructions=")).collect();
    assert_eq!(all.len(), 1, "one -c developer_instructions carries everything");
    let parsed: toml::Table = format!("v = {}", all[0].strip_prefix("developer_instructions=").unwrap()).parse().unwrap();
    let text = parsed["v"].as_str().unwrap();
    assert!(text.starts_with("Use tabs.\n\n# You are the bro orchestrator"), "{text}");
    assert!(text.contains("# Caveman mode"));
    assert!(crate::orchestrator::skill_path(&home).is_file());
}

#[test]
fn orchestrator_pi_and_omp_get_the_ctl_brief() {
    let _sb = setup();
    let c = build(&orchestrator(Harness::Pi), &orchestrator_ctx()).unwrap();
    let f = arg_after(&c.args, "--append-system-prompt").unwrap();
    assert!(std::fs::read_to_string(f).unwrap().contains("bro ctl list_sessions"));
    let mut cx = caveman_ctx(crate::caveman::Level::Caveman);
    cx.bridge_url = Some("http://127.0.0.1:7357".into());
    let c = build(&orchestrator(Harness::Omp), &cx).unwrap();
    let flags: Vec<&String> = c.args.iter().filter(|a| a.starts_with("--append-system-prompt=")).collect();
    assert_eq!(flags.len(), 1, "{:?}", c.args);
    let body = std::fs::read_to_string(flags[0].strip_prefix("--append-system-prompt=").unwrap()).unwrap();
    assert!(body.contains("You are the bro orchestrator") && body.contains("# Caveman mode"));
}

/// A Create Slop launch: Claudia and a roster character, SLOPCANNON switched on, on a machine with nothing else.
fn slop(harness: Harness) -> LaunchSpec {
    use crate::studio::{Character, Kit, Source};
    let bone = Character { source: Source::Slop, slug: "chinese-bone-b6b8d48b5a2f".into(), name: "Chinese Bone".into(), ..Character::claudia() };
    LaunchSpec { studio: Some(Kit { cast: vec![bone, Character::claudia()], tools: vec![crate::studio::SLOPCANNON.into()] }), ..spec(harness, None, None, None) }
}

fn slop_ctx() -> LaunchCtx {
    LaunchCtx { studio_facts: Some(crate::studio::Facts::default()), ..ctx() }
}

#[test]
fn create_slop_claude_gets_the_cast_the_tools_and_the_brief() {
    let _sb = setup();
    let c = build(&slop(Harness::Claude), &slop_ctx()).unwrap();
    assert_eq!(env(&c, "BRO_CREATE_SLOP"), Some("1"));
    assert!(c.label.starts_with("slop · claude"), "{}", c.label);
    let brief = std::fs::read_to_string(arg_after(&c.args, "--append-system-prompt-file").unwrap()).unwrap();
    assert!(brief.starts_with("# Create Slop") && brief.contains("MCP server `claudia`, read-only.") && brief.contains("MCP server `slopcannon`."), "{brief}");
    let mcp: Value = serde_json::from_str(&std::fs::read_to_string(arg_after(&c.args, "--mcp-config").unwrap()).unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["chinese-bone-b6b8d48b5a2f"]["url"], "https://character.slop.cc/characters/chinese-bone-b6b8d48b5a2f/mcp?version=1");
    assert_eq!(mcp["mcpServers"]["claudia"], json!({ "type": "http", "url": "https://claudia.gallery/mcp" }));
    assert_eq!(mcp["mcpServers"]["slopcannon"]["url"], "https://api.slop.cc/mcp");
    // reading a character never asks; SLOPCANNON spends, so it keeps the session's permission mode
    assert!(has_seq(&c.args, &["--allowedTools", "mcp__chinese-bone-b6b8d48b5a2f", "mcp__claudia", "--mcp-config"]), "{:?}", c.args);
    // the variadic options come last, after every other option
    let tools_at = c.args.iter().position(|a| a == "--allowedTools").unwrap();
    assert!(c.args[..tools_at].iter().any(|a| a == "--append-system-prompt-file"));
    // bro names the session, and keeps the kit under that name
    let id = arg_after(&c.args, "--session-id").unwrap().to_string();
    assert!(uuid::Uuid::parse_str(&id).is_ok(), "{id}");
    assert_eq!(crate::studio::session_kit(&id), slop(Harness::Claude).studio);

    // a literal prompt stays last, with the options ahead of the `--`
    let mut s = slop(Harness::Claude);
    s.extra_args = vec!["--".into(), "make me a film".into()];
    let c = build(&s, &slop_ctx()).unwrap();
    let end = c.args.iter().position(|a| a == "--").unwrap();
    assert!(c.args[..end].iter().any(|a| a == "--mcp-config") && c.args[..end].iter().any(|a| a == "--append-system-prompt-file"), "{:?}", c.args);
    assert_eq!(c.args.last().map(String::as_str), Some("make me a film"));

    // --strict-mcp-config keeps the brief and takes no servers
    let mut s = slop(Harness::Claude);
    s.extra_args = vec!["--strict-mcp-config".into()];
    let c = build(&s, &slop_ctx()).unwrap();
    assert!(!c.args.iter().any(|a| a == "--mcp-config" || a == "--allowedTools"), "{:?}", c.args);
    assert!(std::fs::read_to_string(arg_after(&c.args, "--append-system-prompt-file").unwrap()).unwrap().contains("As JSON: https://claudia.gallery/api/canon.json"));

    // A plain launch gets none of it.
    let c = build(&spec(Harness::Claude, None, None, None), &slop_ctx()).unwrap();
    assert!(env(&c, "BRO_CREATE_SLOP").is_none() && !c.args.iter().any(|a| a == "--mcp-config" || a == "--append-system-prompt-file"), "{:?}", c.args);
}

#[test]
fn resuming_a_create_slop_session_brings_its_kit_back() {
    let _sb = setup();
    let first = build(&slop(Harness::Claude), &slop_ctx()).unwrap();
    let id = arg_after(&first.args, "--session-id").unwrap().to_string();
    // continued from the Continue tab: a plain resume of that id, with no kit named
    let mut resume = spec(Harness::Claude, None, None, None);
    resume.resume = Some(Resume { session_id: id.clone(), fork: false });
    let c = build(&resume, &slop_ctx()).unwrap();
    assert!(c.label.starts_with("slop · claude"), "{}", c.label);
    assert!(has_seq(&c.args, &["--resume", &id]), "{:?}", c.args);
    assert!(!c.args.iter().any(|a| a == "--session-id"), "it keeps its own id: {:?}", c.args);
    let mcp: Value = serde_json::from_str(&std::fs::read_to_string(arg_after(&c.args, "--mcp-config").unwrap()).unwrap()).unwrap();
    assert!(mcp["mcpServers"].get("claudia").is_some() && mcp["mcpServers"].get("slopcannon").is_some());
    assert!(std::fs::read_to_string(arg_after(&c.args, "--append-system-prompt-file").unwrap()).unwrap().contains("# Create Slop"));

    // a fork is a new conversation: it gets an id of its own, kept with the same kit
    resume.resume = Some(Resume { session_id: id.clone(), fork: true });
    let c = build(&resume, &slop_ctx()).unwrap();
    let forked = arg_after(&c.args, "--session-id").unwrap().to_string();
    assert_ne!(forked, id);
    assert!(c.args.iter().any(|a| a == "--fork-session"));
    assert_eq!(crate::studio::session_kit(&forked), crate::studio::session_kit(&id));

    // any other session resumes as it always did
    resume.resume = Some(Resume { session_id: "11111111-2222-3333-4444-555555555555".into(), fork: false });
    let c = build(&resume, &slop_ctx()).unwrap();
    assert!(!c.args.iter().any(|a| a == "--mcp-config" || a == "--append-system-prompt-file"), "{:?}", c.args);
    assert!(env(&c, "BRO_CREATE_SLOP").is_none());
}

#[test]
fn create_slop_claude_merges_with_caveman() {
    let _sb = setup();
    let mut cx = caveman_ctx(crate::caveman::Level::Caveman);
    cx.studio_facts = Some(crate::studio::Facts::default());
    let c = build(&slop(Harness::Claude), &cx).unwrap();
    assert_eq!(c.args.iter().filter(|a| *a == "--append-system-prompt-file").count(), 1, "{:?}", c.args);
    let merged = std::fs::read_to_string(arg_after(&c.args, "--append-system-prompt-file").unwrap()).unwrap();
    assert!(merged.contains("# Create Slop") && merged.contains("# Caveman mode"), "{merged}");
}

#[test]
fn create_slop_codex_gets_the_servers_that_need_no_sign_in() {
    let _sb = setup();
    let home = crate::paths::codex_local_dir();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("config.toml"), "developer_instructions = \"Use tabs.\"\n").unwrap();
    let c = build(&slop(Harness::Codex), &slop_ctx()).unwrap();
    assert!(c.label.starts_with("slop · codex"), "{}", c.label);
    assert!(has_seq(&c.args, &["-c", "mcp_servers.claudia.url=\"https://claudia.gallery/mcp\""]), "{:?}", c.args);
    assert!(has_seq(&c.args, &["-c", "mcp_servers.chinese-bone-b6b8d48b5a2f.url=\"https://character.slop.cc/characters/chinese-bone-b6b8d48b5a2f/mcp?version=1\""]), "{:?}", c.args);
    assert!(!c.args.iter().any(|a| a.starts_with("mcp_servers.slopcannon.")), "Codex signs in to a server from its own config: {:?}", c.args);
    let all: Vec<&String> = c.args.iter().filter(|a| a.starts_with("developer_instructions=")).collect();
    assert_eq!(all.len(), 1);
    let parsed: toml::Table = format!("v = {}", all[0].strip_prefix("developer_instructions=").unwrap()).parse().unwrap();
    let text = parsed["v"].as_str().unwrap();
    assert!(text.starts_with("Use tabs.\n\n# Create Slop"), "{text}");
    assert!(text.contains("Not connected in this session. Its MCP server is https://api.slop.cc/mcp."));

    // one you added to this home yourself stays yours, and counts as connected
    std::fs::write(home.join("config.toml"), "[mcp_servers.slopcannon]\nurl = \"https://api.slop.cc/mcp\"\n\n[mcp_servers.claudia]\nurl = \"https://claudia.gallery/mcp\"\n").unwrap();
    let c = build(&slop(Harness::Codex), &slop_ctx()).unwrap();
    assert!(!c.args.iter().any(|a| a.starts_with("mcp_servers.claudia.") || a.starts_with("mcp_servers.slopcannon.")), "{:?}", c.args);
    let text = c.args.iter().find_map(|a| a.strip_prefix("developer_instructions=")).unwrap();
    assert!(text.contains("MCP server `slopcannon`."), "{text}");
}

#[test]
fn create_slop_pi_and_omp_get_the_brief_with_plain_json() {
    let _sb = setup();
    let c = build(&slop(Harness::Pi), &slop_ctx()).unwrap();
    let body = std::fs::read_to_string(arg_after(&c.args, "--append-system-prompt").unwrap()).unwrap();
    assert!(body.contains("# Create Slop") && body.contains("This harness has no MCP") && body.contains("character.json?version=1"), "{body}");
    let c = build(&slop(Harness::Omp), &slop_ctx()).unwrap();
    let flag = c.args.iter().find(|a| a.starts_with("--append-system-prompt=")).unwrap();
    assert!(std::fs::read_to_string(flag.strip_prefix("--append-system-prompt=").unwrap()).unwrap().contains("# Create Slop"));
    assert!(c.label.starts_with("slop · omp"), "{}", c.label);
}

#[test]
fn gemini_needs_a_google_sign_in_then_routes_every_harness_through_the_proxy() {
    let _sb = setup();
    let cfg = crate::config::Config::load().unwrap();
    // not signed in: launches and routes are refused with the sign-in hint
    let err = build(&spec(Harness::Claude, None, Some("gemini"), Some("gemini-4-argon")), &ctx()).unwrap_err();
    assert!(format!("{err:#}").contains("bro gemini login"));
    assert!(resolve_upstream("gemini", None, &cfg).is_err());

    let creds = crate::gemini::creds_path();
    crate::util::write_json_pretty(&creds, &json!({ "access_token": "a", "refresh_token": "r", "expires_at": 0 })).unwrap();
    assert_eq!(resolve_upstream("gemini", None, &cfg).unwrap(), UpstreamTarget::GeminiCodeAssist { creds_file: creds });

    let c = build(&spec(Harness::Claude, None, Some("gemini"), Some("gemini-4-argon")), &ctx()).unwrap();
    let route = c.route.clone().unwrap();
    assert_eq!(route.upstream, "gemini");
    assert_eq!(env(&c, "ANTHROPIC_BASE_URL").unwrap(), format!("{PROXY}/r/{}", route.route_id));
    assert_eq!(env(&c, "ANTHROPIC_MODEL"), Some("gemini-4-argon"));
    assert_eq!(env(&c, "CLAUDE_CODE_DISABLE_1M_CONTEXT"), Some("1"));

    let c = build(&spec(Harness::Codex, None, Some("gemini"), Some("gemini-4-argon")), &ctx()).unwrap();
    assert_eq!(c.route.as_ref().unwrap().upstream, "gemini");
    assert!(c.args.iter().any(|a| a == "model_context_window=1048576"));

    let c = build(&spec(Harness::Pi, None, Some("gemini"), None), &ctx()).unwrap();
    assert_eq!(c.route.as_ref().unwrap().model.as_deref(), Some("gemini-4-argon"));
}

#[test]
fn provider_models_tell_claude_code_and_codex_their_real_window() {
    let _sb = setup();
    crate::util::write_json_pretty(&crate::gemini::creds_path(), &json!({ "refresh_token": "r" })).unwrap();
    let c = build(&spec(Harness::Claude, None, Some("gemini"), Some("gemini-4-argon-high")), &ctx()).unwrap();
    assert_eq!(env(&c, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"), Some("1048576"));
    assert_eq!(env(&c, "CLAUDE_CODE_MAX_OUTPUT_TOKENS"), Some("65536"));
    let c = build(&spec(Harness::Claude, None, Some("gemini"), Some("gemini-4-argon-medium")), &ctx()).unwrap();
    assert_eq!(env(&c, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"), Some("1048576"));
    // a model the catalogue doesn't size gets nothing
    let c = build(&spec(Harness::Claude, None, Some("zai"), Some("glm-5.3")), &ctx()).unwrap();
    assert_eq!(env(&c, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"), None);
    // ...until the cached OpenRouter catalogue does
    let data = json!([{ "id": "z-ai/glm-5.3", "context_length": 202752, "top_provider": { "max_completion_tokens": 131072 } }]);
    crate::util::write_json_pretty(&crate::catalogue::openrouter_cache_path(), &Value::Array(crate::catalogue::map_openrouter(&data))).unwrap();
    let c = build(&spec(Harness::Claude, None, Some("zai"), Some("glm-5.3")), &ctx()).unwrap();
    assert_eq!(env(&c, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"), Some("202752"));
    assert_eq!(env(&c, "CLAUDE_CODE_MAX_OUTPUT_TOKENS"), Some("131072"));

    let c = build(&spec(Harness::Codex, None, Some("gemini"), Some("gemini-4-argon-high")), &ctx()).unwrap();
    let arg = c.args.iter().find(|a| a.starts_with("model_catalog_json=")).expect("catalog arg");
    let path: String = toml::from_str::<toml::Table>(arg).unwrap()["model_catalog_json"].as_str().unwrap().into();
    let cat: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let m = cat["models"].as_array().unwrap().iter().find(|m| m["slug"] == "gemini-4-argon-high").unwrap();
    assert_eq!(m["context_window"], 1048576);
    assert_eq!(m["display_name"], "Gemini 4 Argon (high thinking)");
    assert!(m.get("supported_reasoning_levels").is_some() && m.get("experimental_supported_tools").is_some());
    let prompt = m["model_messages"]["instructions_template"].as_str().unwrap();
    assert!(prompt.contains("based on Gemini 4 Argon (high thinking)") && !prompt.contains("based on GPT-"), "{}", &prompt[..120]);
}

fn mod_ctx() -> LaunchCtx {
    let on = crate::claude_mod::ClaudeModSettings { on: true, ..Default::default() };
    LaunchCtx { claude_mod: Some(on), ..ctx() }
}

#[test]
fn claude_launches_load_bros_mod() {
    let _sb = setup();
    let c = build(&spec(Harness::Claude, Some("claude:work"), None, None), &mod_ctx()).unwrap();
    let dir = arg_after(&c.args, "--plugin-dir").expect("the mod's folder");
    assert!(Path::new(dir).join(".claude-plugin/plugin.json").is_file());
    assert_eq!(env(&c, "BRO_PROFILE"), Some("claude:work"));
    assert_eq!(env(&c, "BRO_BACKEND"), Some("claude:work"));
    assert_eq!(env(&c, "BRO_VERSION"), Some(env!("CARGO_PKG_VERSION")));
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(arg_after(&c.args, "--settings").unwrap()).unwrap()).unwrap();
    assert_eq!(settings["pluginConfigs"]["bro"]["options"]["chime"], true);
    assert!(settings.get("theme").is_none(), "Claude keeps its own theme");

    // a provider: the mod hears who serves the model
    let z = build(&spec(Harness::Claude, None, Some("zai"), Some("glm-5.3")), &mod_ctx()).unwrap();
    assert_eq!(env(&z, "BRO_BACKEND"), Some("zai"));
    assert_eq!(env(&z, "BRO_PROFILE"), Some("claude:local"));
}

#[test]
fn bros_mod_can_be_turned_off() {
    let _sb = setup();
    let mut cx = mod_ctx();
    cx.claude_mod = Some(crate::claude_mod::ClaudeModSettings { on: false, ..Default::default() });
    let c = build(&spec(Harness::Claude, None, None, None), &cx).unwrap();
    assert!(c.args.iter().all(|a| a != "--plugin-dir" && a != "--settings"), "{:?}", c.args);
    // and without the mod in the context, Claude runs as it ships
    let c = build(&spec(Harness::Claude, None, None, None), &ctx()).unwrap();
    assert!(c.args.iter().all(|a| a != "--plugin-dir") && env(&c, "BRO_PROFILE").is_none());
}

#[test]
fn bros_mod_sits_among_the_options_and_yields_to_your_settings() {
    let _sb = setup();
    let mut s = spec(Harness::Claude, None, None, None);
    s.extra_args = vec!["--settings".into(), "mine.json".into(), "--".into(), "--plugin-dir".into()];
    let c = build(&s, &mod_ctx()).unwrap();
    let dashdash = c.args.iter().position(|a| a == "--").unwrap();
    let flag = c.args.iter().position(|a| a == "--plugin-dir").unwrap();
    assert!(flag < dashdash, "{:?}", c.args);
    assert_eq!(c.args.iter().filter(|a| *a == "--settings").count(), 1, "yours wins: no mod options then");
}

fn peers_ctx() -> LaunchCtx {
    LaunchCtx { bro_bin: Some(PathBuf::from("/opt/bro/bro")), ..ctx() }
}

fn settings_of(c: &CommandSpec) -> Value {
    serde_json::from_str(&std::fs::read_to_string(arg_after(&c.args, "--settings").expect("a --settings file")).unwrap()).unwrap()
}

fn set_peers(cx: &mut LaunchCtx, option: &str) {
    let k = crate::claude_env::knob(crate::peers::KNOB).unwrap();
    cx.claude_env.set_choice(k, k.options.iter().position(|o| o.id == option).unwrap());
}

#[test]
fn claude_sessions_reach_only_their_project_unless_you_say_otherwise() {
    let _sb = setup();
    let s = settings_of(&build(&spec(Harness::Claude, None, None, None), &peers_ctx()).unwrap());
    let send = &s["hooks"]["PreToolUse"][0];
    assert_eq!(send["matcher"], "SendMessage");
    assert_eq!(send["hooks"][0]["command"], "/opt/bro/bro", "bro itself, exec form: no shell to quote for");
    assert_eq!(send["hooks"][0]["args"], json!(["hook", "peers", "project", "/work"]));
    assert_eq!(s["hooks"]["PostToolUse"][0]["matcher"], "ListAgents");
    assert_eq!(s["hooks"]["PostToolUse"][0]["hooks"][0], send["hooks"][0]);
    assert!(s.get("crossSessionInbound").is_none(), "this project's sessions still get through");

    let mut cx = peers_ctx();
    set_peers(&mut cx, "off");
    let s = settings_of(&build(&spec(Harness::Claude, None, None, None), &cx).unwrap());
    assert_eq!(s["hooks"]["PreToolUse"][0]["hooks"][0]["args"][2], "off");
    assert_eq!(s["crossSessionInbound"], "refuse");
    assert_eq!(s["isolatePeerMachines"], true);

    set_peers(&mut cx, "default");
    let c = build(&spec(Harness::Claude, None, None, None), &cx).unwrap();
    assert!(c.args.iter().all(|a| a != "--settings"), "Claude's own reach: {:?}", c.args);
    // nor without bro's executable to run
    let c = build(&spec(Harness::Claude, None, None, None), &ctx()).unwrap();
    assert!(c.args.iter().all(|a| a != "--settings"), "{:?}", c.args);
}

#[test]
fn peer_hooks_share_the_settings_file_with_caveman_and_skip_the_orchestrator() {
    let _sb = setup();
    let mut cx = caveman_ctx(crate::caveman::Level::Caveman);
    cx.bro_bin = Some(PathBuf::from("/opt/bro/bro"));
    let s = settings_of(&build(&spec(Harness::Claude, None, None, None), &cx).unwrap());
    assert!(s["hooks"]["SubagentStart"].is_array() && s["hooks"]["SessionStart"].is_array(), "{s}");
    assert_eq!(s["hooks"]["PreToolUse"][0]["matcher"], "SendMessage");

    let o = LaunchCtx { bridge_url: Some("http://127.0.0.1:7357".into()), ..peers_ctx() };
    let c = build(&orchestrator(Harness::Claude), &o).unwrap();
    assert!(c.args.iter().all(|a| a != "--settings"), "the orchestrator reaches every project: {:?}", c.args);
}

fn peon_ctx() -> LaunchCtx {
    LaunchCtx { bro_bin: Some(PathBuf::from("/opt/bro/bro")), peon: crate::peon::PeonSettings { on: true, ..Default::default() }, ..ctx() }
}

#[test]
fn peon_sounds_hook_every_harness_bro_starts() {
    let _sb = setup();
    // Claude: bro's hook on each event, in the launch's settings
    let s = settings_of(&build(&spec(Harness::Claude, Some("claude:work"), None, None), &peon_ctx()).unwrap());
    for e in crate::peon::wire::CLAUDE_EVENTS {
        let hooks = s["hooks"][e].as_array().unwrap_or_else(|| panic!("{e}: {s}"));
        assert!(hooks.iter().any(|g| g["hooks"][0]["args"] == json!(["hook", "peon", "claude"])), "{e}");
    }
    // Codex: hooks and their trust as overrides
    let c = build(&spec(Harness::Codex, None, None, None), &peon_ctx()).unwrap();
    assert!(c.args.iter().any(|a| a.starts_with("hooks.Stop=") && a.contains("hook peon codex")), "{:?}", c.args);
    assert!(c.args.iter().any(|a| a.starts_with("hooks.state=")));
    // Pi and omp: the extension, and where bro is
    for h in [Harness::Pi, Harness::Omp] {
        let c = build(&spec(h, None, None, None), &peon_ctx()).unwrap();
        let ext = arg_after(&c.args, "-e").unwrap_or_else(|| panic!("{h:?}: {:?}", c.args));
        assert!(ext.ends_with(".ts"));
        assert_eq!(env(&c, "BRO_PEON_BIN"), Some("/opt/bro/bro"));
        assert_eq!(env(&c, "BRO_PEON_HARNESS"), Some(h.label()));
    }
    // off, or a harness switched off: nothing
    let off = LaunchCtx { peon: crate::peon::PeonSettings { on: false, ..Default::default() }, ..peon_ctx() };
    assert!(build(&spec(Harness::Codex, None, None, None), &off).unwrap().args.iter().all(|a| !a.starts_with("hooks.")));
    let no_pi = LaunchCtx { peon: crate::peon::PeonSettings { on: true, pi: false, ..Default::default() }, ..peon_ctx() };
    assert!(arg_after(&build(&spec(Harness::Pi, None, None, None), &no_pi).unwrap().args, "-e").is_none());
}

#[test]
fn a_login_running_peon_ping_itself_gets_no_second_copy() {
    let _sb = setup();
    let work = crate::paths::claude_accounts_dir().join("work");
    std::fs::write(work.join("settings.json"), r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"bash ~/.claude/hooks/peon-ping/peon.sh"}]}]}}"#).unwrap();
    let c = build(&spec(Harness::Claude, Some("claude:work"), None, None), &peon_ctx()).unwrap();
    if arg_after(&c.args, "--settings").is_some() {
        let s = settings_of(&c);
        let stop = s["hooks"]["Stop"].as_array().cloned().unwrap_or_default();
        assert!(stop.iter().all(|g| g["hooks"][0]["args"] != json!(["hook", "peon", "claude"])), "{s}");
    }
    // the other account still gets bro's
    let s = settings_of(&build(&spec(Harness::Claude, Some("claude:other"), None, None), &peon_ctx()).unwrap());
    assert!(s["hooks"]["Stop"].as_array().unwrap().iter().any(|g| g["hooks"][0]["args"] == json!(["hook", "peon", "claude"])));
}

/// npm's own `cmd-shim` for a global package (what `npm i -g @openai/codex` writes).
#[cfg(windows)]
const NPM_SHIM: &str = r#"@ECHO off
GOTO start
:find_dp0
SET dp0=%~dp0
EXIT /b
:start
SETLOCAL
CALL :find_dp0

IF EXIST "%dp0%\node.exe" (
  SET "_prog=%dp0%\node.exe"
) ELSE (
  SET "_prog=node"
  SET PATHEXT=%PATHEXT:;.JS;=;%
)

endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\@openai\codex\bin\codex.js" %*
"#;

/// An npm global dir (spaces and `&` in its path) holding a codex shim whose script is `js`.
#[cfg(windows)]
fn npm_codex(sb: &Sandbox, js: &str) -> (PathBuf, PathBuf) {
    let npm = sb.home().join("npm global & co");
    let script = npm.join(r"node_modules\@openai\codex\bin\codex.js");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, js).unwrap();
    std::fs::write(npm.join("codex.cmd"), NPM_SHIM.replace('\n', "\r\n")).unwrap();
    (npm, script)
}

#[cfg(windows)]
fn set_path(dirs: &[&Path]) {
    // SAFETY: the sandbox holds the env lock and restores PATH.
    unsafe { std::env::set_var("PATH", std::env::join_paths(dirs).unwrap()) };
}

#[cfg(windows)]
#[test]
fn npm_shims_run_node_directly_and_other_shims_keep_cmd_exe() {
    let sb = setup();
    let (npm, script) = npm_codex(&sb, "");
    let node_dir = sb.home().join("node");
    std::fs::create_dir_all(&node_dir).unwrap();
    std::fs::write(node_dir.join("node.exe"), "").unwrap();
    set_path(&[&npm, &node_dir]);
    let c = build(&spec(Harness::Codex, None, None, None), &ctx()).unwrap();
    assert!(crate::util::same_path(Path::new(&c.program), &node_dir.join("node.exe")), "{}", c.program);
    assert!(crate::util::same_path(Path::new(&c.args[0]), &script));
    assert_eq!(&c.args[1..], ["--no-daemon"]);

    // a node.exe beside the shim wins, as in the shim itself
    std::fs::write(npm.join("node.exe"), "").unwrap();
    assert!(crate::util::same_path(Path::new(&program_and_args("codex", vec![]).0), &npm.join("node.exe")));
    std::fs::remove_file(npm.join("node.exe")).unwrap();

    let through_cmd = || program_and_args("codex", vec!["x".into()]);
    // `node` only as another shim
    std::fs::rename(node_dir.join("node.exe"), node_dir.join("node.cmd")).unwrap();
    assert_eq!(through_cmd().0, "cmd.exe");
    std::fs::rename(node_dir.join("node.cmd"), node_dir.join("node.exe")).unwrap();
    // node flags from the script's shebang
    let flags = NPM_SHIM.replace("\"%_prog%\"  \"", "\"%_prog%\" --no-warnings \"");
    std::fs::write(npm.join("codex.cmd"), flags).unwrap();
    assert_eq!(through_cmd().0, "cmd.exe");
    // a hand-written wrapper ending in npm's line but running something else as `_prog`
    let custom = NPM_SHIM.replace(r#"SET "_prog=node""#, r#"SET "_prog=python""#);
    std::fs::write(npm.join("codex.cmd"), custom).unwrap();
    assert_eq!(through_cmd().0, "cmd.exe");
    let custom = format!("@ECHO off\r\nSET \"_prog=%~dp0\\tool.exe\"\r\nCALL setup.cmd\r\n{}", NPM_SHIM.lines().last().unwrap());
    std::fs::write(npm.join("codex.cmd"), custom).unwrap();
    assert_eq!(through_cmd().0, "cmd.exe");
    // a non-JS target
    std::fs::write(npm.join("codex.cmd"), NPM_SHIM.replace(r"bin\codex.js", r"bin\codex.sh")).unwrap();
    assert_eq!(through_cmd().0, "cmd.exe");
    // a script that isn't there
    std::fs::write(npm.join("codex.cmd"), NPM_SHIM).unwrap();
    std::fs::remove_file(&script).unwrap();
    let (program, args) = through_cmd();
    assert_eq!(program, "cmd.exe");
    assert!(args[1].to_lowercase().ends_with("codex.cmd") && args[2] == "x", "{args:?}");
}

/// The resolved npm codex launch, spawned for real in a PTY with a script that records its argv:
/// every argument bro builds (peon's `-c` hooks carry `<`, `>`, `&`, quotes) arrives byte for byte,
/// with exactly one `--no-daemon` whether or not the user passed one, and literals after `--` kept.
/// Uses the machine's Node, and is skipped without one.
#[cfg(windows)]
#[test]
fn npm_codex_receives_every_argument_through_a_pty() {
    use portable_pty::CommandBuilder;
    let node = std::env::var_os("ProgramFiles").map(|p| PathBuf::from(p).join(r"nodejs\node.exe")).filter(|p| p.is_file());
    let Some(node) = node else {
        eprintln!("skipped: no Node at %ProgramFiles%\\nodejs");
        return;
    };
    let sb = setup();
    let (npm, script) =
        npm_codex(&sb, "require('fs').writeFileSync(process.env.BRO_ARGV_OUT, JSON.stringify(process.argv.slice(2)))");
    set_path(&[&npm, node.parent().unwrap()]);
    let out = sb.home().join("argv.json");
    let weird = r#"<a & b | c > d> "q" 'p' %PATH% ^! \"x\\ trailing\"#;
    let bro_bin = sb.home().join(r"Program Files (x86)\bro & co\bro.exe");

    let extras: [Vec<String>; 3] =
        [vec![], vec!["--no-daemon".into()], vec!["--".into(), "--no-daemon".into(), weird.into(), String::new()]];
    for sounds in [true, false] {
        for extra in &extras {
            let lx = LaunchCtx { bro_bin: Some(bro_bin.clone()), peon: crate::peon::PeonSettings { on: sounds, ..Default::default() }, ..ctx() };
            let mut s = spec(Harness::Codex, None, None, Some(weird));
            s.extra_args = extra.clone();
            let c = build(&s, &lx).unwrap();
            assert!(crate::util::same_path(Path::new(&c.program), &node), "{}", c.program);
            assert!(crate::util::same_path(Path::new(&c.args[0]), &script));
            let args = &c.args[1..];
            assert!(args.iter().any(|a| a.contains('<')));
            assert_eq!(args.iter().any(|a| a.starts_with("hooks.state=")), sounds, "{args:?}");
            let options = args.iter().take_while(|a| *a != "--");
            assert_eq!(options.filter(|a| *a == "--no-daemon").count(), 1, "{args:?}");
            assert!(args.ends_with(extra));

            let _ = std::fs::remove_file(&out);
            let mut cmd = CommandBuilder::new(&c.program);
            cmd.args(&c.args);
            cmd.cwd(sb.home());
            for (k, v) in &c.env {
                cmd.env(k, v);
            }
            cmd.env("BRO_ARGV_OUT", &out);
            let status = run_in_pty(cmd);
            assert!(matches!(status, Some(ref s) if s.success()), "sounds {sounds}, {extra:?}: {status:?}");
            let got: Vec<String> = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
            assert_eq!(got, args, "sounds {sounds}, {extra:?}");
        }
    }
}

/// Run `cmd` in a ConPTY, answering its startup cursor query (`ESC[6n`) like a terminal would.
/// None when it hasn't exited within 30s; it is killed then.
#[cfg(windows)]
fn run_in_pty(cmd: portable_pty::CommandBuilder) -> Option<portable_pty::ExitStatus> {
    use portable_pty::{PtySize, native_pty_system};
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};
    let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let mut reader = pair.master.try_clone_reader().unwrap();
    // detached: a reader still blocked after the child is gone must not hang the test
    std::thread::spawn(move || {
        let (mut buf, mut tail) = ([0u8; 8192], Vec::new());
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            tail.extend_from_slice(&buf[..n]);
            for _ in 0..tail.windows(4).filter(|w| *w == b"\x1b[6n").count() {
                let _ = writer.write_all(b"\x1b[1;1R").and_then(|_| writer.flush());
            }
            tail.drain(..tail.len().saturating_sub(3));
        }
    });
    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let until = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break Some(s);
        }
        if Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    drop(pair.master);
    status
}

// ------------------------------------------------------------------ proxy mode

fn shared_ctx() -> LaunchCtx {
    LaunchCtx { shared_logins: true, ..ctx() }
}

/// A Codex profile signed in with ChatGPT.
fn chatgpt_login(name: &str) {
    let dir = crate::paths::codex_profiles_dir().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("auth.json"), r#"{"auth_mode":"chatgpt","tokens":{"access_token":"h.p.s","refresh_token":"r","account_id":"acct"}}"#).unwrap();
}

fn route_of(c: &CommandSpec) -> &RouteRequest {
    c.route.as_ref().expect("goes through the proxy")
}

#[test]
fn proxy_mode_claude_stays_signed_in_and_sends_its_requests_to_the_shared_route() {
    let _sb = setup();
    let c = build(&spec(Harness::Claude, None, None, Some("opus")), &shared_ctx()).unwrap();
    // ~/.claude isn't signed in here: the first signed-in account holds the session
    assert!(env(&c, "CLAUDE_CONFIG_DIR").unwrap().ends_with("other"), "{:?}", env(&c, "CLAUDE_CONFIG_DIR"));
    assert_eq!(c.store.as_deref(), Some("claude:other"));
    let id = logins_route_id("tok", LOGINS_CLAUDE, None);
    assert!(id.starts_with('k') && id.len() == 25, "unguessable: {id}");
    assert_eq!(env(&c, "ANTHROPIC_BASE_URL"), Some(format!("{PROXY}/r/{id}").as_str()));
    assert_eq!(env(&c, "_CLAUDE_CODE_ASSUME_FIRST_PARTY_BASE_URL"), Some("1"), "Anthropic's own API to Claude Code");
    for k in ["ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"] {
        assert!(env(&c, k).is_none() && removes(&c, k), "{k}: it signs in as its own login");
    }
    for k in claude::MODEL_VARS {
        assert!(env(&c, k).is_none(), "{k}: /model picks as ever");
    }
    assert!(has_seq(&c.args, &["--model", "opus"]));
    assert_eq!(c.label, "claude · opus");
    let r = route_of(&c);
    assert_eq!((r.route_id.as_str(), r.upstream.as_str(), r.model.as_deref()), (id.as_str(), LOGINS_CLAUDE, None));
    assert!(matches!(resolve_upstream(&r.upstream, None, &crate::config::Config::default()).unwrap(), UpstreamTarget::ClaudeLogins));

    // a launch naming a login runs signed in as it (its conversations live there), on the same route
    let named = build(&spec(Harness::Claude, Some("claude:work"), None, None), &shared_ctx()).unwrap();
    assert!(env(&named, "CLAUDE_CONFIG_DIR").unwrap().ends_with("work"));
    assert_eq!(route_of(&named).route_id, id);
    // the pool and Claude's native provider are the shared logins too
    for provider in ["pool", "anthropic"] {
        let p = build(&spec(Harness::Claude, None, Some(provider), None), &shared_ctx()).unwrap();
        assert_eq!(route_of(&p).upstream, LOGINS_CLAUDE, "{provider}");
    }
    // off, a login is just that login
    let off = build(&spec(Harness::Claude, Some("claude:work"), None, None), &ctx()).unwrap();
    assert!(off.route.is_none() && env(&off, "ANTHROPIC_BASE_URL").is_none());
    // without the proxy the host starts one and builds again
    assert!(build(&spec(Harness::Claude, None, None, None), &LaunchCtx { shared_logins: true, ..LaunchCtx::default() }).unwrap_err().is::<ProxyRequired>());
}

#[test]
fn proxy_mode_codex_keeps_chatgpt_and_its_own_openai_provider() {
    let _sb = setup();
    chatgpt_login("team");
    let c = build(&spec(Harness::Codex, None, None, Some("gpt-5.5")), &shared_ctx()).unwrap();
    assert!(env(&c, "CODEX_HOME").unwrap().ends_with("team"), "the ChatGPT login holds the session");
    assert_eq!(c.store.as_deref(), Some("codex:team"));
    let id = logins_route_id("tok", LOGINS_CODEX, None);
    let base = format!("openai_base_url=\"{PROXY}/r/{id}/backend-api/codex\"");
    assert!(has_seq(&c.args, &["-c", base.as_str()]), "{:?}", c.args);
    assert!(has_seq(&c.args, &["-c", "features.enable_request_compression=false"]));
    assert!(!c.args.iter().any(|a| a.starts_with("model_provider")), "Codex keeps its own openai provider: {:?}", c.args);
    assert!(env(&c, codex::CODEX_KEY_ENV).is_none(), "it signs in with ChatGPT, not a key");
    assert!(has_seq(&c.args, &["--model", "gpt-5.5"]));
    assert_eq!(c.label, "codex · gpt-5.5");
    assert_eq!(route_of(&c).upstream, LOGINS_CODEX);
    assert!(matches!(resolve_upstream(LOGINS_CODEX, None, &crate::config::Config::default()).unwrap(), UpstreamTarget::CodexLogins));
}

#[test]
fn proxy_mode_needs_a_signed_in_login_and_skips_api_keys() {
    let sb = setup();
    // codex:smol has no login and ~/.codex only an API key: nothing to share
    std::fs::create_dir_all(sb.home().join(".codex")).unwrap();
    std::fs::write(sb.home().join(".codex").join("auth.json"), r#"{"OPENAI_API_KEY":"sk-1","tokens":null}"#).unwrap();
    let e = build(&spec(Harness::Codex, None, None, None), &shared_ctx()).unwrap_err();
    assert!(format!("{e:#}").contains("signed-in Codex"), "{e:#}");
    chatgpt_login("team");
    assert!(env(&build(&spec(Harness::Codex, Some("codex:local"), None, None), &shared_ctx()).unwrap(), "CODEX_HOME").unwrap().ends_with("team"), "an API-key login can't hold a shared session");
}

#[test]
fn proxy_mode_shares_logins_across_families_and_with_pi() {
    let _sb = setup();
    chatgpt_login("team");
    // Claude Code on GPT, through the shared Codex logins
    let c = build(&spec(Harness::Claude, Some("codex:team"), None, Some("gpt-5.5")), &shared_ctx()).unwrap();
    let r = route_of(&c);
    assert_eq!((r.upstream.as_str(), r.model.as_deref()), (LOGINS_CODEX, Some("gpt-5.5")));
    assert_eq!(r.route_id, logins_route_id("tok", LOGINS_CODEX, Some("gpt-5.5")), "its own route: the model maps Claude's aliases");
    assert_eq!(env(&c, "ANTHROPIC_AUTH_TOKEN"), Some("tok"));
    assert_eq!(env(&c, "ANTHROPIC_MODEL"), Some("gpt-5.5"));
    // Codex on Claude, through the shared Claude logins
    let x = build(&spec(Harness::Codex, Some("claude:work"), None, Some("claude-opus-4-8")), &shared_ctx()).unwrap();
    assert_eq!(route_of(&x).upstream, LOGINS_CLAUDE);
    // the shared logins are a choice of their own when proxy mode is off
    let pick = build(&spec(Harness::Claude, None, Some(LOGINS_CLAUDE), None), &ctx()).unwrap();
    assert_eq!(env(&pick, "_CLAUDE_CODE_ASSUME_FIRST_PARTY_BASE_URL"), Some("1"));
    // Pi on them, presented by the proxy as Claude Code
    let pi = build(&spec(Harness::Pi, None, Some(LOGINS_CLAUDE), Some("claude-sonnet-5")), &shared_ctx()).unwrap();
    assert_eq!(route_of(&pi).upstream, LOGINS_CLAUDE);
    assert_eq!(env(&pi, crate::launch::pi::PI_KEY_ENV), Some("tok"));
    assert!(has_seq(&pi.args, &["--provider", "bro-proxy-logins-claude", "--model", "claude-sonnet-5"]), "{:?}", pi.args);
    assert_eq!(pi.label, "pi · claude logins · claude-sonnet-5");
    // Pi's own login stays its own
    assert!(build(&spec(Harness::Pi, None, None, None), &shared_ctx()).unwrap().route.is_none());
}

#[test]
fn effort_reaches_each_harness_its_own_way() {
    let _sb = setup();
    assert_eq!(effort_args(Harness::Claude, "high"), ["--effort", "high"]);
    assert_eq!(effort_args(Harness::Codex, "medium"), ["-c", "model_reasoning_effort=\"medium\""]);
    assert_eq!(effort_args(Harness::Codex, "none"), ["-c", "model_reasoning_effort=\"low\""]);
    assert!(effort_args(Harness::Pi, "low").is_empty() && effort_args(Harness::Omp, "low").is_empty());
    assert!(effort_args(Harness::Claude, "bogus").is_empty());

    let mut s = spec(Harness::Claude, None, None, None);
    s.extra_args = effort_args(Harness::Claude, "low");
    let c = build(&s, &ctx()).unwrap();
    assert!(has_seq(&c.args, &["--effort", "low"]), "{:?}", c.args);
    assert_eq!(env(&c, "MAX_THINKING_TOKENS"), None);

    // none: lowest Claude level, extended thinking off for this process only
    s.extra_args = effort_args(Harness::Claude, "none");
    let c = build(&s, &ctx()).unwrap();
    assert!(has_seq(&c.args, &["--effort", "low"]), "{:?}", c.args);
    assert!(!c.args.iter().any(|a| a == "none"));
    assert_eq!(env(&c, "MAX_THINKING_TOKENS"), Some("0"));

    let mut s = spec(Harness::Codex, None, None, None);
    s.extra_args = effort_args(Harness::Codex, "none");
    let c = build(&s, &ctx()).unwrap();
    assert!(has_seq(&c.args, &["-c", "model_reasoning_effort=\"low\""]), "{:?}", c.args);
}
