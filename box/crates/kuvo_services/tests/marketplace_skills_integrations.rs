//! Integration tests for row 5.5b: Marketplace, skill removal/restore, MCP setup,
//! integrations upgrade, and `kuvo/programs`.

use std::{collections::BTreeMap, fs, path::Path, sync::Arc};

use bytes::Bytes;
use http::{HeaderMap, Method};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use kuvo_services::{
    config::{ConfigPaths, SERVERS, SettingsRead},
    integrations::{
        keys::KeyStore,
        mcp_setup::{command_line, command_words, server_setup, server_setups, web_address},
        upgrade::{upgrade_before_engine, upgrade_integrations},
    },
    marketplace::{
        ResidentMarketplace,
        bots::{MarketplaceScope, project_bot_scope},
        installations::{Installations, InstalledSkill, RemovedSkill, skill_revision},
        routes::StandalonePeers,
    },
    skills::{ResidentSkills, store::pack_file},
    vault::{Resident as VaultResident},
};
use serde_json::{Map, Value, json};

async fn dispatch_json(disp: &Dispatcher, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let bytes = body.map(|v| Bytes::from(serde_json::to_vec(&v).unwrap())).unwrap_or_default();
    let route_method = method.clone();
    let req = DispatchRequest {
        method,
        path: path.into(),
        headers: HeaderMap::new(),
        body: bytes,
        caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
    };
    let reply = disp.dispatch(req, tokio_util::sync::CancellationToken::new()).await;
    let status = reply.status.as_u16();
    let raw = reply.checked_body(route_method.as_str(), path).await;
    (status, serde_json::from_slice(&raw).unwrap_or(Value::Null))
}

async fn dispatch_bytes(disp: &Dispatcher, method: Method, path: &str) -> (u16, Vec<u8>) {
    let req = DispatchRequest {
        method: method.clone(),
        path: path.into(),
        headers: HeaderMap::new(),
        body: Bytes::new(),
        caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
    };
    let reply = disp.dispatch(req, tokio_util::sync::CancellationToken::new()).await;
    (reply.status.as_u16(), reply.checked_body(method.as_str(), path).await.to_vec())
}

fn put_skill(folder: &Path, name: &str) {
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("SKILL.md"), format!("---\nname: {name}\ndescription: A test skill\n---\nInstructions.\n")).unwrap();
    fs::write(folder.join("example.txt"), "Keep this file.").unwrap();
}

/// The coding agents' own folders, as the skill roots read them from the environment, pointed at a
/// folder of these tests' own: never the runner's (its CLAUDE_CONFIG_DIR is real data). One folder
/// for the whole process, set once before any test reads it, so tests running together agree.
fn own_agent_folders() {
    static SET: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    SET.get_or_init(|| {
        let folder = tempfile::tempdir().unwrap();
        for (var, name) in [("CLAUDE_CONFIG_DIR", ".claude"), ("CODEX_HOME", ".codex"), ("GROK_HOME", ".grok")] {
            // SAFETY: set once, under the lock, before any of these tests reads the environment.
            unsafe { std::env::set_var(var, folder.path().join(name)) };
        }
        folder
    });
}

async fn make_marketplace_box(root: &Path) -> (Dispatcher, ResidentMarketplace, ResidentSkills, Arc<VaultResident>) {
    own_agent_folders();
    let home = root.join("box");
    let account = root.join("home");
    fs::create_dir_all(home.join("box")).unwrap();
    fs::create_dir_all(&account).unwrap();
    fs::write(home.join("box/opencode.json"), "{}").unwrap();
    let vault = VaultResident::new_fixture(&home, account.clone(), &account, Some("TestBox".into()));
    let mut reg = Registry::new();
    let skills = ResidentSkills::start(&mut reg, &home, &account, None);
    let mp = ResidentMarketplace::start(
        &mut reg, &home, &account, false, "TestBox".into(), None,
        vault.clone(), skills.store.clone(), skills.library.clone(), Arc::new(StandalonePeers),
        Arc::new(|_| true),
    ).await;
    let disp = reg.build(LineTiming::default());
    (disp, mp, skills, vault)
}

#[tokio::test]
async fn bundled_catalog_png_logos_catalog_skill_install_and_bot_scope_projection() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;

    // Downloads can skip unfamiliar entries. Nothing we ship should be skipped,
    // including Slack, which is decoded but hidden until its broker is available.
    let snapshot = mp.service.catalog.catalog();
    assert_eq!(snapshot.apps.len(), 11);
    assert!(snapshot.apps.iter().any(|a| a.id == "slack" && a.auth == "broker"));
    assert!(snapshot.agents.is_empty());
    assert_eq!(snapshot.skills.len(), 9);

    let (st, listed) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    assert_eq!(st, 200);
    let areas = listed["areas"].as_array().unwrap();
    assert_eq!(areas[0]["count"], 10);
    assert_eq!(areas[1]["id"], "agents");
    assert_eq!(areas[1]["title"], "Bots");
    assert_eq!(areas[1]["count"], 0);
    assert_eq!(areas[1]["items"], json!([]));
    assert_eq!(areas[1]["empty"], "No ready-made bots yet.");
    assert_eq!(areas[2]["count"], 9);
    let apps = areas[0]["items"].as_array().unwrap();
    assert!(!apps.iter().any(|a| a["id"] == "slack"));
    let gh = apps.iter().find(|a| a["id"] == "github").unwrap();
    assert_eq!(gh["logo"], "kuvo/marketplace/apps/github/logo");

    let (logo_st, logo_bytes) = dispatch_bytes(&disp, Method::GET, "kuvo/marketplace/apps/github/logo").await;
    assert_eq!(logo_st, 200);
    assert_eq!(&logo_bytes[..8], b"\x89PNG\r\n\x1a\n");

    // Install catalog skill review-changes
    let (d_st, detail) = dispatch_json(&disp, Method::GET, "kuvo/marketplace/skills/review-changes", None).await;
    assert_eq!(d_st, 200);
    let avail = &detail["available"];
    let (add_st, _) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/skills/review-changes/add", Some(json!({
        "version": avail["version"],
        "revision": avail["revision"],
    }))).await;
    assert_eq!(add_st, 200);
    let skill_md = fs::read_to_string(tmp.path().join("box/config/opencode/skills/review-changes/SKILL.md")).unwrap();
    assert!(skill_md.contains("Report concrete findings"));

    // Bot scope projection preserves existing policies and scopes apps + skills
    let bot_ws = tmp.path().join("bot-ws");
    fs::create_dir_all(&bot_ws).unwrap();
    fs::write(bot_ws.join("opencode.json"), r#"{"policies":[{"action":"edit","resource":"*","effect":"allow"}]}"#).unwrap();
    let scope = MarketplaceScope {
        agent: "reviewer".into(), version: "1".into(), request: "req_1234567890123456789012".into(),
        apps: vec!["github".into()], skills: vec!["review-changes".into()],
    };
    let state = Installations {
        format: 1, apps: vec![],
        skills: vec![
            InstalledSkill { name: "review-changes".into(), files: vec![pack_file("SKILL.md", b"# a")], source: None, origin: "created".into(), version: None },
            InstalledSkill { name: "other-skill".into(), files: vec![pack_file("SKILL.md", b"# b")], source: None, origin: "created".into(), version: None },
        ],
        removed_apps: Default::default(),
        removed_skills: None,
    };
    project_bot_scope(&bot_ws, &scope, &state).unwrap();
    let cfg: Value = serde_json::from_str(&fs::read_to_string(bot_ws.join("opencode.json")).unwrap()).unwrap();
    let pols = cfg["policies"].as_array().unwrap();
    assert!(pols.iter().any(|p| p["action"] == "edit"));
    assert!(pols.iter().any(|p| p["action"] == "mcp.use" && p["resource"] == "marketplace-*" && p["effect"] == "deny"));
    assert!(pols.iter().any(|p| p["action"] == "mcp.use" && p["resource"] == "marketplace-github" && p["effect"] == "allow"));
    assert!(pols.iter().any(|p| p["action"] == "skill.use" && p["resource"] == "other-skill" && p["effect"] == "deny"));
    assert!(!pols.iter().any(|p| p["action"] == "skill.use" && p["resource"] == "review-changes"));

    skills.stop();
    mp.stop().await;
}

/// Two synthetic ready-made bots, kept as the last refresh would have left them: one with a look
/// of its own, one without.
#[tokio::test]
async fn a_ready_made_bots_look_is_in_the_list_and_its_details_only_where_the_catalog_gives_one() {
    let tmp = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let read = |file: &str| serde_json::from_slice::<Value>(&fs::read(root.join(file)).unwrap()).unwrap();
    let mut catalog = read("catalog/index.json");
    let with_look = read("box/test/fixtures/marketplace/agent.json");
    let mut without = with_look.clone();
    without["id"] = json!("trail-log");
    without["title"] = json!("Trail Log");
    without.as_object_mut().unwrap().remove("look");
    catalog["revision"] = json!(catalog["revision"].as_u64().unwrap_or(0) + 1);
    catalog["agents"] = json!([with_look, without]);
    let kept = tmp.path().join("box/box/marketplace");
    fs::create_dir_all(&kept).unwrap();
    fs::write(kept.join("catalog-v1.json"), catalog.to_string()).unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;

    let (status, listed) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    assert_eq!(status, 200);
    let rows = listed["areas"][1]["items"].as_array().unwrap();
    assert_eq!(rows.iter().map(|row| &row["id"]).collect::<Vec<_>>(), ["garden-log", "trail-log"]);
    for (row, look) in rows.iter().zip([with_look.get("look"), None]) {
        let id = row["id"].as_str().unwrap();
        let (status, details) = dispatch_json(&disp, Method::GET, &format!("kuvo/marketplace/agents/{id}"), None).await;
        assert_eq!(status, 200);
        assert_eq!((row.get("look"), details.get("look")), (look, look), "{id}");
    }

    skills.stop();
    mp.stop().await;
}

#[tokio::test]
async fn help_reports_actual_installed_apps_without_connection_details() {
    use kuvo_agents::tool_relay::NativeTools;
    use kuvo_services::browser::tools::ToolServer;

    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/github/add", None).await.0, 200);
    let (status, _) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "title":"Docs MCP", "url":"https://docs.example.com/mcp", "auth":"open"
    }))).await;
    assert_eq!(status, 200);
    let tools = ToolServer::new(tmp.path().join("box"), false).unwrap();
    tools.attach(&disp);
    tools.set_marketplace(&mp.service);
    let reply = tools.request(Some("ses_help"), true, json!({
        "jsonrpc":"2.0", "id":1, "method":"tools/call",
        "params":{"name":"kuvo_help","arguments":{"question":"Which integrations are connected?"}}
    }), tokio_util::sync::CancellationToken::new(), None).await;
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("docs.example.com"));
    assert!(!text.contains("marketplace-docs-mcp"));
    let reply: Value = serde_json::from_str(text).unwrap();
    let apps = reply["setup"]["addedAppsOnAgentComputer"].as_array().unwrap();
    assert!(apps.iter().any(|app| app["name"] == "Docs MCP" && app["connection"] == "ready"));
    assert!(apps.iter().any(|app| app["name"] == "GitHub" && app["connection"] == "sign-in"));
    assert!(apps.iter().all(|app| app.as_object().unwrap().len() == 2));
    assert_eq!(reply["setup"]["addedAppsMayBeMissing"], false);
    skills.stop();
    mp.stop().await;
}

#[tokio::test]
async fn marketplace_app_token_vault_projection_and_removal_clean_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, vault) = make_marketplace_box(tmp.path()).await;

    // Make encrypted vault so token credentials can be saved
    let mut v = kuvo_services::vault::Vault::open_fixture(&tmp.path().join("box"));
    let key = v.make().unwrap();
    drop(v);
    fs::remove_file(tmp.path().join("box/box/vault/test-system-key")).unwrap();
    // Unlock resident vault via its unlock route is covered in vault tests; test open app + locked token app here
    let (st, card) = dispatch_json(&disp, Method::GET, "kuvo/marketplace/apps/github", None).await;
    assert_eq!(st, 200);
    assert_eq!(card["auth"], "token");
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/github/add", None).await.0, 200);
    // Vault is actually locked: both detail and fleet report that, not just a missing vault.
    assert_eq!(dispatch_json(&disp, Method::GET, "kuvo/marketplace/apps/github", None).await.1["connection"], "locked");
    assert_eq!(dispatch_json(&disp, Method::GET, "kuvo/marketplace/apps/github/connections", None).await.1["computers"][0]["state"], "locked");
    let (c_st, _) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/github/connect", Some(json!({ "token": "ghp_secret123456" }))).await;
    assert_eq!(c_st, 423);

    // A custom open app belongs to Kuvo’s relay, not the coding agent settings.
    let (cust_st, cust) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "title": "Docs MCP",
        "url": "https://docs.example.com/mcp",
        "auth": "open",
    }))).await;
    assert_eq!(cust_st, 200);
    assert_eq!(cust["id"], "docs-mcp");
    // Legacy callers can repeat their old title/url/auth request.
    let (status, repeated) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "title":"Docs MCP", "url":"https://docs.example.com/mcp", "auth":"open"
    }))).await;
    assert_eq!(status, 200);
    assert_eq!(repeated["id"], "docs-mcp");
    assert_eq!(repeated["installed"], true);
    let SettingsRead::Ok(cfg) = mp.service.config.read_settings() else { panic!("settings") };
    assert!(cfg.get("mcp").is_none());
    let index = tmp.path().join("box/box/marketplace/mcp-tools-v1.json");
    let cfg: Value = serde_json::from_slice(&fs::read(&index).unwrap()).unwrap();
    let entry = &cfg["marketplace-docs-mcp"];
    assert!(entry["url"].as_str().unwrap().starts_with("http://127.0.0.1:"));
    assert!(entry["url"].as_str().unwrap().ends_with("/marketplace/mcp/docs-mcp"));
    assert_eq!(dispatch_json(&disp, Method::DELETE, "kuvo/marketplace/apps/docs-mcp", None).await.0, 200);
    let cfg_after: Value = serde_json::from_slice(&fs::read(index).unwrap()).unwrap();
    assert_eq!(cfg_after, json!({}));

    // Keep key variable used
    assert!(!key.expose().is_empty());
    let _ = vault;
    skills.stop();
    mp.stop().await;
}

#[tokio::test]
async fn skill_removal_only_archives_and_restores_kuvo_created_and_folder_skills() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    let home = tmp.path().join("home");
    let box_home = tmp.path().join("box");

    // Agent skills are not listed, nor can a delete route or a saved removal
    // move them. The same name inside Kuvo's store can be removed normally.
    let roots = [
        home.join(".claude/skills/synced"),
        home.join(".codex/skills"),
        home.join(".agents/skills"),
        box_home.join("agents/antigravity/profile/antigravity-cli/skills"),
        home.join(".grok/skills"),
        home.join(".cursor/skills"),
        home.join(".gemini/skills"),
    ];
    let name = "external-tool-skill";
    for root in &roots { put_skill(&root.join(name), name); }
    let (_, listed) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    assert!(!listed["areas"][2]["items"].as_array().unwrap().iter().any(|s| s["id"] == name));
    let route = format!("kuvo/marketplace/skills/{name}");
    assert_eq!(dispatch_json(&disp, Method::GET, &route, None).await.0, 404);
    assert_eq!(dispatch_json(&disp, Method::DELETE, &route, None).await.0, 404);
    let input = roots[0].join(name);
    let import = json!({"folder": input});
    let add_route = "kuvo/marketplace/skills/add-to-kuvo";
    let (status, added) = dispatch_json(&disp, Method::POST, add_route, Some(import.clone())).await;
    assert_eq!(status, 200, "{added}");
    assert_eq!(added["id"], name);
    assert_eq!(added["problems"], json!([]));
    assert_eq!(dispatch_json(&disp, Method::POST, add_route, Some(import)).await.0, 409);
    let own = box_home.join("config/opencode/skills").join(name);
    assert_eq!(fs::read(own.join("SKILL.md")).unwrap(), fs::read(input.join("SKILL.md")).unwrap());
    let (status, detail) = dispatch_json(&disp, Method::GET, &route, None).await;
    assert_eq!(status, 200);
    assert_eq!(dispatch_json(&disp, Method::DELETE, &route, Some(json!({"was":detail["revision"]}))).await.0, 200);
    assert!(!own.exists());
    mp.service.reconcile(None, &[]).await;
    for root in roots { assert_eq!(fs::read_to_string(root.join(name).join("example.txt")).unwrap(), "Keep this file."); }

    // Created skill create -> edit -> delete -> restore
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/skills/create", Some(json!({
        "name": "created-example", "description": "test desc", "instructions": "Do it."
    }))).await.0, 200);
    let (_, det) = dispatch_json(&disp, Method::GET, "kuvo/marketplace/skills/created-example", None).await;
    assert_eq!(dispatch_json(&disp, Method::DELETE, "kuvo/marketplace/skills/created-example", Some(json!({ "was": det["revision"] }))).await.0, 200);
    assert!(!box_home.join("config/opencode/skills/created-example").exists());
    let (_, listed) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    let del_id = listed["areas"][2]["here"]["deleted"]["items"].as_array().unwrap()
        .iter().find(|i| i["title"] == "created-example").unwrap()["id"].clone();
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/skills/restore", Some(json!({ "id": del_id }))).await.0, 200);
    assert_eq!(dispatch_json(&disp, Method::GET, "kuvo/marketplace/skills/created-example", None).await.1["origin"], "created");

    // Folder preview -> install -> delete -> restore preserves supporting files
    let import_dir = tmp.path().join("folder-import");
    put_skill(&import_dir, "folder-example");
    let (p_st, prev) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/skills/preview", Some(json!({ "folder": import_dir.to_string_lossy() }))).await;
    assert_eq!(p_st, 200);
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/skills/install", Some(json!({ "preview": prev["preview"] }))).await.0, 200);
    assert_eq!(fs::read_to_string(box_home.join("config/opencode/skills/folder-example/example.txt")).unwrap(), "Keep this file.");

    skills.stop();
    mp.stop().await;
}

#[tokio::test]
async fn integrations_upgrade_updates_pinned_packages_migrates_official_and_respects_update_trial() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("box");
    fs::create_dir_all(home.join("box/keys")).unwrap();
    fs::create_dir_all(home.join("run")).unwrap();
    fs::create_dir_all(home.join("bin")).unwrap();

    let catalog = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test/fixtures/routes/box/integrations.json");
    let config = ConfigPaths::for_home(&home, false);
    let keys = KeyStore::for_home(&home, false);
    let figma_key = "KUVO_KEY_FIGMA_FIGMA_API_KEY";
    let todoist_key = "KUVO_KEY_TODOIST_TODOIST_API_KEY";
    fs::write(home.join("box/keys").join(figma_key), "tok").unwrap();
    fs::write(home.join("box/keys").join(todoist_key), "tok").unwrap();

    fs::write(&config.config_file, serde_json::to_string(&json!({
        "model": "mine/best",
        "mcp": { "servers": {
            "todoist": { "type": "local", "command": ["kuvo-npx", "@doist/todoist-mcp@1.0.0"], "environment": { "TODOIST_API_KEY": format!("{{env:{todoist_key}}}") }, "disabled": true },
            "figma": { "type": "local", "command": ["kuvo-npx", "figma-developer-mcp@0.6.0", "--stdio"], "environment": { "FIGMA_API_KEY": format!("{{file:{}/{figma_key}}}", config.keys_named) } },
            "mine": { "type": "local", "command": ["npx", "mine"] },
            "kuvo": { "type": "local", "command": ["kuvo"] },
            "kuvo-browser": { "type": "local", "command": ["kuvo-browser"] },
        } }
    })).unwrap()).unwrap();

    // Update trial prevents deleting figma key
    fs::write(home.join("run/update-trial"), "a release on trial").unwrap();
    upgrade_before_engine(&config, &catalog, &home.join("bin/mcp-catalog.json"));
    upgrade_integrations(&config, &keys, &catalog, &home.join("bin/mcp-catalog.json")).await;
    assert!(home.join("box/keys").join(figma_key).exists(), "key kept while update on trial");

    // Once trial finishes, figma switches to official and deletes its obsolete key; todoist updates pin + KUVO_NPX_APART + {file:...}
    fs::remove_file(home.join("run/update-trial")).unwrap();
    upgrade_integrations(&config, &keys, &catalog, &home.join("bin/mcp-catalog.json")).await;
    assert!(!home.join("box/keys").join(figma_key).exists(), "obsolete figma key deleted");
    assert!(home.join("box/keys").join(todoist_key).exists());
    let SettingsRead::Ok(after) = config.read_settings() else { panic!("readable") };
    let servers = after[SERVERS[0]][SERVERS[1]].as_object().unwrap();
    assert_eq!(servers["todoist"]["command"], json!(["kuvo-npx", "@todoist/mcp@21.0.0"]));
    assert_eq!(servers["todoist"]["disabled"], true);
    assert_eq!(servers["todoist"]["codemode"], false);
    assert_eq!(servers["todoist"]["environment"]["KUVO_NPX_APART"], "1");
    assert_eq!(servers["todoist"]["environment"]["TODOIST_API_KEY"], format!("{{file:{}/{todoist_key}}}", config.keys_named));
    assert_eq!(servers["figma"]["type"], "remote");
    assert_eq!(servers["mine"]["codemode"], false);
    assert!(servers["kuvo"].get("codemode").is_none());
    assert!(!servers.contains_key("kuvo-browser"), "the tools' entry by their old name is gone");
}

#[test]
fn mcp_setup_parses_all_readme_formats() {
    // A server's setup pasted as its documentation gives it.
    let gh = server_setup(r#"{ "mcpServers": { "github": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-github"], "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "<YOUR_TOKEN>" } } } }"#).unwrap();
    assert_eq!(gh.name.as_deref(), Some("github"));
    assert_eq!(gh.command, vec!["npx", "-y", "@modelcontextprotocol/server-github"]);
    assert_eq!(gh.environment, BTreeMap::from([("GITHUB_PERSONAL_ACCESS_TOKEN".into(), "<YOUR_TOKEN>".into())]));

    let fs_snip = server_setup("\"filesystem\": {\n  // comment\n  \"command\": \"npx\", \"args\": [\"-y\", \"@modelcontextprotocol/server-filesystem\", \"/Users/me/Desktop\",],\n},").unwrap();
    assert_eq!(fs_snip.command, vec!["npx", "-y", "@modelcontextprotocol/server-filesystem", "/Users/me/Desktop"]);

    let cc = server_setup("claude mcp add --scope=user -e A=1 B=2 KEY= weather -- uvx weather-mcp").unwrap();
    assert_eq!(cc.name.as_deref(), Some("weather"));
    assert_eq!(cc.command, vec!["uvx", "weather-mcp"]);
    assert_eq!(cc.environment.get("KEY").map(String::as_str), Some(""));
    assert!(server_setup("claude mcp add-from-claude-desktop").is_none());

    let two = r#"{"mcpServers": {"b": {"command": "y"}, "a": {"command": "x"}}}"#;
    assert!(server_setup(two).is_none());
    assert_eq!(server_setups(two).iter().map(|s| s.name.as_deref().unwrap()).collect::<Vec<_>>(), vec!["a", "b"]);

    assert_eq!(command_words(r#"npx -y "@scope/a b" 'c d' e\ f "g\.h""#), vec!["npx", "-y", "@scope/a b", "c d", "e f", r#"g\.h"#]);
    assert_eq!(command_line(&["npx".into(), "a b".into(), "q\"t".into(), "".into()]), r#"npx "a b" "q\"t" """#);
    assert_eq!(web_address("mcp.example.com/mcp").as_deref(), Some("https://mcp.example.com/mcp"));
    assert_eq!(web_address("localhost:3000/mcp").as_deref(), Some("http://localhost:3000/mcp"));
    assert!(web_address("tools").is_none());
    assert!(web_address("ftp://example.com").is_none());
}

#[tokio::test]
async fn marketplace_integrations_unifies_catalog_custom_and_local_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, vault) = make_marketplace_box(tmp.path()).await;
    // A local command already installed by the old settings page, disabled so it cannot start.
    assert!(matches!(mp.service.config.change_settings(&json!([{
        "path": ["mcp", "servers", "github"],
        "value": { "type": "local", "command": ["fixture-tool"], "disabled": true },
        "was": null
    }])), kuvo_services::config::SettingsChanged::Ok(_)));
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "title": "Fixture web", "url": "https://fixture.invalid/mcp", "auth": "open"
    }))).await.0, 200);
    let (status, all) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    assert_eq!(status, 200);
    let area = &all["areas"][0];
    assert_eq!(area["id"], "apps");
    assert_eq!(area["title"], "Integrations");
    assert_eq!(area["actions"][0]["id"], "custom");
    assert_eq!(area["actions"][0]["title"], "Add Integration");
    assert_eq!(area["actions"][0]["form"]["fields"].as_array().unwrap().len(), 1);
    assert_eq!(area["actions"][0]["form"]["fields"][0]["id"], "input");
    assert_eq!(area["count"], 12);
    assert!(!area["categories"].as_array().unwrap().iter().any(|c| c["title"] == "Yours" || c["title"] == ""));
    assert_eq!(area["filters"], json!([{ "id": "added", "title": "Added", "count": 2 }]));
    let rows = area["items"].as_array().unwrap();
    let offered = rows.iter().find(|r| r["id"] == "github").unwrap();
    assert_eq!(offered["added"], false);
    let custom = rows.iter().find(|r| r["id"] == "fixture-web").unwrap();
    assert_eq!(custom["added"], true);
    assert_eq!(custom["category"], "");
    assert_eq!(custom["connection"], "ready");
    assert_eq!(custom["address"], "https://fixture.invalid");
    // Legacy title/url/auth already saved the custom app above.
    let (status, check) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"https://fixture.invalid/other", "title":"Fixture web", "check":true
    }))).await;
    assert_eq!(status, 200);
    assert_eq!(check["kind"], "web");
    assert_eq!(check["nameTaken"], true);
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"https://fixture.invalid/other", "title":"Fixture web"
    }))).await.0, 409);
    let (status, check) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"https://fixture.invalid/mcp", "title":"GitHub", "check":true
    }))).await;
    assert_eq!(status, 200);
    assert_eq!(check["kind"], "web");
    assert_eq!(check["nameTaken"], true);
    let local = rows.iter().find(|r| r["server"] == "github").unwrap();
    assert_eq!(local["id"], "local:here:github");
    assert_eq!(local["computer"], "here");
    assert_eq!(local["computerName"], "TestBox");
    assert_eq!(local["kind"], "local");
    assert_eq!(local["added"], true);
    assert_eq!(local["connection"], "off");
    assert_eq!(local["category"], "");
    // A manually configured remote link can carry secrets in every URL component.
    assert!(matches!(mp.service.config.change_settings(&json!([{
        "path":["mcp","servers","private-link"], "value":{"type":"remote",
        "url":"https://fixture-user:fixture-password@private.invalid/fixture-path?key=fixture-query#fixture-fragment",
        "headers":{"X-Key":"fixture-header"}, "disabled":true}, "was":null
    }])), kuvo_services::config::SettingsChanged::Ok(_)));
    let (_, listed) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    let remote = listed["areas"][0]["items"].as_array().unwrap().iter().find(|r| r["server"] == "private-link").unwrap();
    assert_eq!(remote["address"], "https://private.invalid");
    for secret in ["fixture-user", "fixture-password", "fixture-path", "fixture-query", "fixture-fragment", "fixture-header"] {
        assert!(!remote.to_string().contains(secret));
    }
    assert_eq!(dispatch_json(&disp, Method::DELETE, "kuvo/marketplace/apps/local%3Ahere%3Aprivate-link", None).await.0, 200);
    let (_, filtered) = dispatch_json(&disp, Method::GET, "kuvo/marketplace?added=true", None).await;
    assert_eq!(filtered["areas"][0]["items"].as_array().unwrap().len(), 2);
    assert_eq!(filtered["areas"][0]["filteredLine"], "2 added integrations");
    assert_eq!(filtered["areas"][0]["filteredCount"], 2);
    assert!(filtered["areas"][0]["categories"].as_array().unwrap().iter().all(|c| c["count"] == 0));
    let (_, filtered) = dispatch_json(&disp, Method::GET, "kuvo/marketplace?category=Code", None).await;
    assert!(filtered["areas"][0]["items"].as_array().unwrap().iter().all(|r| r["category"] == "Code"));
    let count = filtered["areas"][0]["items"].as_array().unwrap().len();
    assert_eq!(filtered["areas"][0]["filteredLine"], format!("{count} integrations in Code"));
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/github/add", None).await.0, 200);
    let (_, filtered) = dispatch_json(&disp, Method::GET, "kuvo/marketplace?added=true&category=Code", None).await;
    let area = &filtered["areas"][0];
    assert_eq!(area["filteredLine"], "1 added integration in Code");
    assert_eq!(area["filteredCount"], 1);
    assert_eq!(area["items"][0]["id"], "github");
    assert_eq!(area["categories"].as_array().unwrap().iter().find(|c| c["title"] == "Code").unwrap()["count"], 1);
    mp.stop().await;
    skills.stop();
    drop(vault);
}

#[tokio::test]
async fn one_field_integration_check_add_and_remove() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;

    let (status, checked) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"npx -y @modelcontextprotocol/server-filesystem \"a folder\"",
        "computer":"here", "check":true
    }))).await;
    assert_eq!(status, 200, "{checked}");
    assert_eq!(checked["kind"], "local");
    assert_eq!(checked["title"], "filesystem");
    assert_eq!(checked["computer"], "here");
    assert_eq!(checked["id"], "local:here:filesystem");
    assert_eq!(checked["nameTaken"], false);
    for own in ["kuvo", "kuvo-browser"] {
        let (status, reserved) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
            "input":own, "check":true
        }))).await;
        assert_eq!(status, 400, "{own}: {reserved}");
        assert_eq!(reserved["message"], "Choose another name.", "{own}");
        let (status, reserved) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
            "input":own
        }))).await;
        assert_eq!(status, 400, "{own}: {reserved}");
        assert_eq!(reserved["message"], "Choose another name.", "{own}");
    }
    let settings = ConfigPaths::for_home(&tmp.path().join("box"), false);
    assert!(matches!(settings.read_settings(), SettingsRead::Ok(m) if m.get("mcp").is_none()));
    let (_, browse) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    let field = browse["areas"][0]["actions"][0]["form"]["fields"][0]["id"].as_str().unwrap();
    let mut values = Map::new();
    values.insert(field.into(), json!("fixture-command"));
    let (status, added) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(Value::Object(values))).await;
    assert_eq!(status, 200);
    assert_eq!(added["id"], "local:here:fixture-command");
    assert_eq!(dispatch_json(&disp, Method::DELETE, "kuvo/marketplace/apps/local%3Ahere%3Afixture-command", None).await.0, 200);

    let (status, added) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"marker-command \"a folder\"", "title":"Files_test", "computer":"here",
        "environment":{"DEMO_VAR":"test-only"}, "codemode":true
    }))).await;
    assert_eq!(status, 200, "{added}");
    assert_eq!(added["id"], "local:here:Files_test");
    let SettingsRead::Ok(cfg) = settings.read_settings() else { panic!("settings") };
    assert_eq!(cfg["mcp"]["servers"]["Files_test"]["command"], json!(["marker-command","a folder"]));
    assert_eq!(cfg["mcp"]["servers"]["Files_test"]["environment"], json!({"DEMO_VAR":"test-only"}));
    assert_eq!(cfg["mcp"]["servers"]["Files_test"]["codemode"], true);
    let (status, _) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"other-command", "title":"Files_test", "computer":"here"
    }))).await;
    assert_eq!(status, 409);
    let (status, checked) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"other-command", "title":"Files_test", "computer":"here", "check":true
    }))).await;
    assert_eq!(status, 200);
    assert_eq!(checked["kind"], "local");
    assert_eq!(checked["title"], "Files_test");
    assert_eq!(checked["nameTaken"], true);
    let (status, _) = dispatch_json(&disp, Method::DELETE, "kuvo/marketplace/apps/local%3Ahere%3AFiles_test", None).await;
    assert_eq!(status, 200);
    let SettingsRead::Ok(cfg) = settings.read_settings() else { panic!("settings") };
    assert!(kuvo_services::config::map_value_at(&cfg, &["mcp","servers","Files_test"]).is_none());

    let (status, checked) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"https://0.0.0.0/mcp", "check":true
    }))).await;
    assert_eq!(status, 200, "{checked}");
    assert_eq!(checked["kind"], "web");
    assert_eq!(checked["title"], "0.0.0.0");
    assert!(checked.get("computer").is_none());

    // Bare executable names and paths are commands, not inferred web addresses.
    for input in ["server.exe", "./bin/server.exe", "relative/server.py"] {
        let (status, checked) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
            "input":input, "check":true
        }))).await;
        assert_eq!(status, 200, "{checked}");
        assert_eq!(checked["kind"], "local");
    }
    let (status, added) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":r"C:\Tools\server.exe C:\Users\fixture", "title":"Windows"
    }))).await;
    assert_eq!(status, 200, "{added}");
    let SettingsRead::Ok(cfg) = settings.read_settings() else { panic!("settings") };
    assert_eq!(cfg["mcp"]["servers"]["Windows"]["command"], json!([r"C:\Tools\server.exe",r"C:\Users\fixture"]));
    assert_eq!(dispatch_json(&disp, Method::DELETE, "kuvo/marketplace/apps/local%3Ahere%3AWindows", None).await.0, 200);

    // A manually configured dotted server is still removable through its opaque row id.
    assert!(matches!(mp.service.config.change_settings(&json!([{
        "path":["mcp","servers","legacy.fixture"], "value":{"type":"local","command":["fixture-tool"],"disabled":true}, "was":null
    }])), kuvo_services::config::SettingsChanged::Ok(_)));
    assert_eq!(dispatch_json(&disp, Method::DELETE, "kuvo/marketplace/apps/local%3Ahere%3Alegacy.fixture", None).await.0, 200);
    let SettingsRead::Ok(cfg) = settings.read_settings() else { panic!("settings") };
    assert!(kuvo_services::config::map_value_at(&cfg, &["mcp","servers","legacy.fixture"]).is_none());

    // The all-zero destination is rejected before networking; a failed check must not store it as open.
    let (status, _) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"https://0.0.0.0/mcp", "title":"Unreachable fixture"
    }))).await;
    assert_eq!(status, 502);
    assert_eq!(dispatch_json(&disp, Method::GET, "kuvo/marketplace/apps/unreachable-fixture", None).await.0, 404);

    // Shared links never store a literal Authorization credential or substitute a local file.
    for headers in [json!({"Authorization":"Bearer fixture-token"}), json!({"X-Fixture":"{file:fixture.txt}"})] {
        let (status, _) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
            "input":"https://fixture.invalid/mcp", "title":"Rejected fixture", "headers":headers
        }))).await;
        assert_eq!(status, 400);
    }
    assert_eq!(dispatch_json(&disp, Method::GET, "kuvo/marketplace/apps/rejected-fixture", None).await.0, 404);

    // A case-insensitive Authorization header prevents any network/OAuth probe.
    let (status, added) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"https://docs.example.com/mcp", "title":"Fixture Docs",
        "headers":{"authorization":"Bearer {env:FIXTURE_DOC_KEY}","X-Foo":"bar"}, "codemode":true
    }))).await;
    assert_eq!(status, 200, "{added}");
    assert_eq!(added["kind"], "web");
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"https://docs.example.com/mcp", "title":"Fixture Docs",
        "headers":{"authorization":"Bearer {env:FIXTURE_DOC_KEY}","X-Foo":"bar"}, "codemode":true
    }))).await.0, 409);
    assert!(added.get("signIn").is_none());
    assert!(added.get("signInError").is_none());
    let SettingsRead::Ok(cfg) = settings.read_settings() else { panic!("settings") };
    assert!(cfg.get("mcp").and_then(|m| m["servers"].get("marketplace-fixture-docs")).is_none());
    let index: Value = serde_json::from_slice(&fs::read(tmp.path().join("box/box/marketplace/mcp-tools-v1.json")).unwrap()).unwrap();
    let entry = &index["marketplace-fixture-docs"];
    assert_eq!(entry["oauth"], false);
    assert!(entry["headers"]["Authorization"].as_str().unwrap().starts_with("Bearer "));
    assert!(!entry.to_string().contains("FIXTURE_DOC_KEY"));
    assert!(!entry.to_string().contains("X-Foo"));
    assert_eq!(dispatch_json(&disp, Method::DELETE, "kuvo/marketplace/apps/fixture-docs", None).await.0, 200);
    skills.stop();
    mp.stop().await;
}

#[tokio::test]
async fn marketplace_reports_connection_and_duplicate_url() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    let body = json!({"title":"Example","url":"https://example.com/mcp","auth":"oauth"});
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(body)).await.0, 200);
    let (status, connections) = dispatch_json(&disp, Method::GET, "kuvo/marketplace/apps/example/connections", None).await;
    assert_eq!(status, 200);
    assert_eq!(connections["computers"][0]["state"], "not-signed-in");
    // An earlier machine-local entry beside the now-shared entry can still be resolved.
    let legacy = json!({"type":"remote","url":"https://example.com/mcp","disabled":true});
    assert!(matches!(mp.service.config.change_settings(&json!([{"path":["mcp","servers","Old-Example"],"value":legacy}])),kuvo_services::config::SettingsChanged::Ok(_)));
    let (status, duplicates) = dispatch_json(&disp, Method::GET, "kuvo/marketplace/apps/example/duplicates", None).await;
    assert_eq!(status,200);
    assert_eq!(duplicates["duplicates"][0]["title"],"Old-Example");
    let (status, keep) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"https://example.com/mcp","title":"Example","duplicateAction":"use-existing","existing":"example"
    }))).await;
    assert_eq!(status,200);
    assert_eq!(keep["id"],"example");
    assert_eq!(keep["usedExisting"],true);
    assert!(matches!(mp.service.config.change_settings(&json!([{"path":["mcp","servers","Old-Example","disabled"],"value":false,"was":true}])),kuvo_services::config::SettingsChanged::Ok(_)));
    let (status, stale) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/example/add", Some(json!({
        "duplicateAction":"replace","duplicates":duplicates["duplicates"]
    }))).await;
    assert_eq!(status,409);
    assert_ne!(stale["duplicates"][0]["revision"],duplicates["duplicates"][0]["revision"]);
    let (_, duplicates) = dispatch_json(&disp, Method::GET, "kuvo/marketplace/apps/example/duplicates", None).await;
    let (status, replaced) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/example/add", Some(json!({
        "duplicateAction":"replace","duplicates":duplicates["duplicates"]
    }))).await;
    assert_eq!(status,200);
    assert_eq!(replaced["problems"],json!([]));
    let (_, after) = dispatch_json(&disp, Method::GET, "kuvo/marketplace/apps/example/duplicates", None).await;
    assert_eq!(after["duplicates"],json!([]));
    let (status, duplicate) = dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "input":"https://example.com/mcp","title":"Another","check":true
    }))).await;
    assert_eq!(status, 200);
    assert_eq!(duplicate["duplicates"][0]["id"], "example");
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/apps/custom", Some(json!({
        "title":"Another","url":"https://example.com/mcp","auth":"oauth"
    }))).await.0, 409);
    skills.stop();
    mp.stop().await;
}

// Reproduce the disk states left after a process stopped between directory moves.
#[tokio::test]
async fn interrupted_managed_skill_swap_keeps_the_previous_package_until_projection_recovers() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/skills/create", Some(json!({
        "name": "durable-example", "description": "test desc", "instructions": "Keep me."
    }))).await.0, 200);
    let target = skills.store.skills_dir.join("durable-example");
    let old = fs::read(target.join("SKILL.md")).unwrap();
    let rev = fs::read(target.join(".kuvo-marketplace.json")).unwrap();
    let backup = skills.store.skills_dir.join(".durable-example.kuvo-before");
    let staged = skills.store.skills_dir.join(".durable-example.kuvo-next");
    skills.stop();
    mp.stop().await;
    fs::write(target.parent().unwrap().join(".durable-example.kuvo-installing"), b"1").unwrap();
    fs::rename(&target, &backup).unwrap();
    put_skill(&staged, "durable-example");
    let unowned = target.parent().unwrap().join(".unrelated.kuvo-before");
    put_skill(&unowned, "unrelated");
    let unowned_stage = target.parent().unwrap().join(".unrelated.kuvo-next");
    put_skill(&unowned_stage, "unrelated");
    let retired = target.parent().unwrap().join(".previous-skill.kuvo-retired");
    put_skill(&retired, "previous-skill");
    // A cut while retiring a managed skill, after removing its managed marker.
    let retirement = target.parent().unwrap().join(".previous-skill.kuvo-retiring");
    fs::write(&retirement, b"1").unwrap();
    // Startup rolls back that interrupted replacement before inspecting desired state.
    let (_disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    assert!(mp.service.reconcile(None, &[]).await.is_empty());
    assert_eq!(fs::read(target.join("SKILL.md")).unwrap(), old);
    assert_eq!(fs::read(target.join(".kuvo-marketplace.json")).unwrap(), rev);
    assert!(!backup.exists());
    assert!(!staged.exists());
    assert!(!retired.exists());
    assert!(!retirement.exists());
    assert_eq!(fs::read_to_string(unowned.join("example.txt")).unwrap(), "Keep this file.");
    assert_eq!(fs::read_to_string(unowned_stage.join("example.txt")).unwrap(), "Keep this file.");
    skills.stop();
    mp.stop().await;
}

#[tokio::test]
async fn interrupted_archive_copy_retires_the_source_once_and_recovery_keeps_the_restore_record() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    let folder = skills.store.skills_dir.join("durable-archive");
    put_skill(&folder, "durable-archive");
    let (_, detail) = dispatch_json(&disp, Method::GET, "kuvo/marketplace/skills/durable-archive", None).await;
    assert_eq!(dispatch_json(&disp, Method::DELETE, "kuvo/marketplace/skills/durable-archive", Some(json!({"was": detail["revision"]}))).await.0, 200);
    let (_, listed) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    let id = listed["areas"][2]["here"]["deleted"]["items"].as_array().unwrap().iter()
        .find(|i| i["title"] == "durable-archive").unwrap()["id"].as_str().unwrap();
    let away = skills.store.trash_dir.join(id);
    let record = skills.store.trash_record_path(id);
    let rec: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    let folder = std::path::PathBuf::from(rec["folder"].as_str().unwrap());
    let journal = skills.store.trash_dir.join(format!(".{id}.move.json"));
    let before_restore = mp.service.installations.read().unwrap();
    // A file operation already on the blocking pool can outlive stop(). Publish
    // each simulated crash as a whole before letting recovery see it.
    let lock = mp.service.installations.marketplace_dir.join("skills.lock");
    let stage_move = || kuvo_store::locks::OwnedLock::acquire(&lock, std::time::Duration::from_secs(15)).unwrap();
    skills.stop();
    mp.stop().await;
    let guard = stage_move();
    put_skill(&folder, "durable-archive");
    // The cross-volume copy was staged and sealed, but has not been published.
    let stage_name = ".kuvo-skill-00000000000000000000000000000001";
    let stage = away.parent().unwrap().join(stage_name);
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("owner"), id.as_bytes()).unwrap();
    fs::rename(&away, stage.join("payload")).unwrap();
    fs::write(&journal, serde_json::to_vec(&json!({"record":rec,"restore":false,"phase":"staged","stage":stage_name})).unwrap()).unwrap();
    drop(guard);
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    assert_eq!(mp.service.reconcile(None, &[]).await, Vec::<String>::new());
    assert!(!folder.exists());
    assert!(!journal.exists());
    assert!(!stage.exists());
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(&record).unwrap()).unwrap(), rec);
    assert_eq!(fs::read_to_string(away.join("example.txt")).unwrap(), "Keep this file.");
    let (_, listed) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    assert_eq!(listed["areas"][2]["here"]["deleted"]["items"].as_array().unwrap().iter().filter(|i| i["title"] == "durable-archive").count(), 1);
    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/skills/restore", Some(json!({"id":id}))).await.0, 200);
    assert_eq!(fs::read_to_string(folder.join("example.txt")).unwrap(), "Keep this file.");

    // A restore was published, but the source copy and archive association
    // haven't been retired. Recovery must retire both, not restore twice.
    skills.stop();
    mp.stop().await;
    let guard = stage_move();
    put_skill(&away, "durable-archive");
    fs::write(&record, serde_json::to_vec(&rec).unwrap()).unwrap();
    fs::write(&journal, serde_json::to_vec(&json!({"record":rec,"restore":true,"phase":"copied"})).unwrap()).unwrap();
    drop(guard);
    let (_disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    // A background check that read the removal before Restore can get its turn
    // after recovery. It must not put the restored skill back in Recently Deleted.
    assert_eq!(mp.service.reconcile(Some(&before_restore), &[]).await, Vec::<String>::new());
    assert!(folder.exists(), "a late check undid the restore");
    assert_eq!(mp.service.reconcile(None, &[]).await, Vec::<String>::new());
    assert!(!away.exists());
    assert!(!record.exists());
    assert!(!journal.exists());
    assert_eq!(fs::read_to_string(folder.join("example.txt")).unwrap(), "Keep this file.");
    assert_eq!(mp.service.reconcile(None, &[]).await, Vec::<String>::new());
    assert_eq!(fs::read_dir(&skills.store.trash_dir).unwrap().count(), 0, "no duplicate archive or record");
    skills.stop();
    mp.stop().await;
}

#[tokio::test]
async fn a_managed_archive_from_an_older_revision_is_updated_after_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let name = "old-revision";
    let key = "00000000-0000-0000-0000-000000000001";
    let home = tmp.path().join("box");
    let target = home.join("config/opencode/skills").join(name);
    let id = format!("{name}-{}", kuvo_services::skills::store::now_secs());
    let trash = home.join("trash/skills");
    let archive = trash.join(&id);
    put_skill(&archive, name);
    let previous = InstalledSkill {
        name: name.into(), origin: "created".into(), source: None, version: None,
        files: ["SKILL.md", "example.txt"].into_iter()
            .map(|path| pack_file(path, &fs::read(archive.join(path)).unwrap())).collect(),
    };
    fs::write(archive.join(".kuvo-marketplace.json"), skill_revision(&previous)).unwrap();
    let record = trash.join(format!(".{id}.json"));
    fs::write(&record, serde_json::to_vec(&json!({
        "folder":target,"name":name,"key":key,"managed":true
    })).unwrap()).unwrap();
    let document = b"---
name: old-revision
description: New version
---
New bytes.
";
    let wanted = InstalledSkill {
        name: name.into(), files: vec![pack_file("SKILL.md", document)], origin: "created".into(), source: None, version: None,
    };
    let state = Installations {
        skills: vec![wanted.clone()],
        removed_apps: Default::default(),
        removed_skills: Some(vec![RemovedSkill {
            name: name.into(), key: key.into(), restored: Some(true), builtin: None, managed: None,
        }]),
        ..Default::default()
    };
    let marketplace = home.join("box/marketplace");
    fs::create_dir_all(&marketplace).unwrap();
    fs::write(marketplace.join("standalone-v1.json"), serde_json::to_vec(&state).unwrap()).unwrap();
    let workspace = home.join("bots/bot_limited/workspace");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join(".kuvo-marketplace.json"), json!({
        "agent":"reviewer", "version":"1", "request":"req_1234567890123456789012", "apps":[], "skills":[]
    }).to_string()).unwrap();
    let (_disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    assert!(mp.service.reconcile(None, &[]).await.is_empty());
    // An earlier list without this skill must not give the bot access to it.
    assert_eq!(mp.service.reconcile(Some(&Installations::default()), &[]).await, Vec::<String>::new());
    let config: Value = serde_json::from_slice(&fs::read(workspace.join("opencode.json")).unwrap()).unwrap();
    assert!(config["policies"].as_array().unwrap().contains(&json!({"action":"skill.use","resource":name,"effect":"deny"})));
    assert_eq!(fs::read(target.join("SKILL.md")).unwrap(), document);
    assert_eq!(fs::read_to_string(target.join(".kuvo-marketplace.json")).unwrap(), skill_revision(&wanted));
    assert!(!archive.exists());
    assert!(!record.exists());
    skills.stop();
    mp.stop().await;
}

#[tokio::test]
async fn an_unowned_archive_stage_is_not_deleted_or_used() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    let name = "stage-collision";
    let source = skills.store.skills_dir.join(name);
    put_skill(&source, name);
    let (_, detail) = dispatch_json(&disp, Method::GET, &format!("kuvo/marketplace/skills/{name}"), None).await;
    assert_eq!(dispatch_json(&disp, Method::DELETE, &format!("kuvo/marketplace/skills/{name}"), Some(json!({"was":detail["revision"]}))).await.0, 200);
    let (_, listed) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    let id = listed["areas"][2]["here"]["deleted"]["items"].as_array().unwrap().iter()
        .find(|i| i["title"] == name).unwrap()["id"].as_str().unwrap();
    let archive = skills.store.trash_dir.join(id);
    let rec: Value = serde_json::from_slice(&fs::read(skills.store.trash_record_path(id)).unwrap()).unwrap();
    let source = std::path::PathBuf::from(rec["folder"].as_str().unwrap());
    let stage_name = ".kuvo-skill-00000000000000000000000000000002";
    let stage = source.parent().unwrap().join(stage_name);
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("owner"), "other operation").unwrap();
    fs::write(stage.join("sentinel"), "Unrelated data").unwrap();
    let journal = skills.store.trash_dir.join(format!(".{id}.move.json"));
    skills.stop();
    mp.stop().await;
    fs::write(&journal, serde_json::to_vec(&json!({"record":rec,"restore":true,"phase":"moving","stage":stage_name})).unwrap()).unwrap();
    let (_disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    assert!(!mp.service.reconcile(None, &[]).await.is_empty());
    assert_eq!(fs::read_to_string(stage.join("sentinel")).unwrap(), "Unrelated data");
    assert_eq!(fs::read_to_string(archive.join("example.txt")).unwrap(), "Keep this file.");
    assert!(!source.exists());
    assert!(journal.exists());
    skills.stop();
    mp.stop().await;
}


// The generated route shapes are the client's contract, including omitted
// unknown fields. Everything goes through the resident Marketplace dispatcher.
#[tokio::test]
async fn skill_editor_contract_keeps_a_new_draft_and_reads_the_saved_package() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp,mp,skills,_vault) = make_marketplace_box(tmp.path()).await;
    let route = "kuvo/marketplace/skill-editor";
    let (status, empty) = dispatch_json(&disp,Method::GET,route,None).await;
    assert_eq!(status,200);
    assert!(empty.get("revision").is_none() && empty.get("draftAgent").is_none());
    let (_, check) = dispatch_json(&disp,Method::GET,"kuvo/marketplace/skill-name?name=contract-skill",None).await;
    assert_eq!(check["available"],true);
    let (status, draft) = dispatch_json(&disp,Method::POST,route,Some(json!({"action":"update","version":empty["version"],"name":"contract-skill","description":"Contract","instructions":"Instructions."}))).await;
    assert_eq!(status,200);
    assert_eq!(draft["held"],true);
    let (status,saved) = dispatch_json(&disp,Method::POST,route,Some(json!({"action":"save","version":draft["version"]}))).await;
    assert_eq!(status,200);
    assert_eq!(saved["held"],false);
    let (status,read) = dispatch_json(&disp,Method::GET,"kuvo/marketplace/skill-editor?skill=contract-skill",None).await;
    assert_eq!(status,200);
    assert_eq!(read["revision"],saved["revision"]);
    assert_eq!(read["instructions"],"Instructions.\n");
    skills.stop();
    mp.stop().await;
}

#[tokio::test]
#[cfg(unix)]
async fn skill_removal_scope_matches_the_installation() {
    let tmp = tempfile::tempdir().unwrap();
    let (disp, mp, skills, _vault) = make_marketplace_box(tmp.path()).await;
    let folder = skills.store.skills_dir.join("local-example");
    put_skill(&folder, "local-example");
    // A nonportable file keeps this legacy folder out of the shared library.
    fs::write(folder.join("CON.txt"), "local").unwrap();
    let route = "kuvo/marketplace/skills/local-example";
    let (_, detail) = dispatch_json(&disp, Method::GET, route, None).await;
    assert_eq!(detail["actions"][0]["confirm"]["scope"], "computer");
    let (_, list) = dispatch_json(&disp, Method::GET, "kuvo/marketplace", None).await;
    let row = list["areas"][2]["items"].as_array().unwrap().iter().find(|s| s["id"] == "local-example").unwrap();
    assert_eq!(row["actions"][0]["confirm"]["scope"], "computer");
    assert_eq!(dispatch_json(&disp, Method::DELETE, route, Some(json!({"was":detail["revision"]}))).await.0, 200);
    assert!(!folder.exists());
    assert!(mp.service.installations.read().unwrap().removed_skills.iter().flatten().all(|r| r.name != "local-example"));

    assert_eq!(dispatch_json(&disp, Method::POST, "kuvo/marketplace/skills/create", Some(json!({
        "name":"shared-example", "description":"Test", "instructions":"Test"
    }))).await.0, 200);
    let route = "kuvo/marketplace/skills/shared-example";
    let (_, detail) = dispatch_json(&disp, Method::GET, route, None).await;
    assert_eq!(detail["actions"][0]["confirm"]["scope"], "all");
    assert_eq!(dispatch_json(&disp, Method::DELETE, route, Some(json!({"was":detail["revision"]}))).await.0, 200);
    assert!(mp.service.installations.read().unwrap().removed_skills.iter().flatten().any(|r| r.name == "shared-example"));
    skills.stop();
    mp.stop().await;
}
