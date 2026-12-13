//! What the stand-in box says of its accounts and settings, and how it signs in: the engine's plans
//! and providers and the coding agents' accounts (`…/api/integration`), the ways in the box offers
//! for each, with what each is, whether Accounts lists it, its mark, how it stands, its line and
//! what can be done with it (`kuvo/sign-in/accounts`,
//! `…/methods`, shaped as `Vectors/sign-in.json` records them), sign-ins started through the box
//! (`kuvo/sign-in/start`, with a device code apart) that go on until a test says how they end (or, in the app's `--stand-in`, finish after a
//! few asks), keys, installs, Disconnect and Sign Out; and this computer's settings (`kuvo/config`,
//! `kuvo/approval`, `kuvo/browser/settings`, the usage settings). All made up: no key is real, and every page is at `.invalid`, which never resolves.

use std::collections::BTreeMap;

pub mod agents;
pub mod mcp;
mod pages;
pub mod tabs;
pub use pages::DIAGNOSTICS;
pub mod vault;

use serde_json::{Map, Value, json};

/// How a sign-in under way stands.
#[derive(Clone, Debug)]
struct Attempt {
    agents: bool,
    account: String,
    status: Value,
    asked: u32,
}

/// The stand-in's accounts and settings.
#[derive(Clone, Debug)]
pub struct Settings {
    engine: Vec<Value>,
    agents: Vec<Value>,
    /// Accounts you added to an agent removed here: hidden with it until it's added back.
    waiting: Vec<Value>,
    ways: BTreeMap<String, Value>,
    ended: Vec<String>,
    /// What a test has the box say of an account, in place of what it would.
    said: BTreeMap<String, Value>,
    attempts: BTreeMap<String, Attempt>,
    next: u32,
    /// The coding agents' bridge isn't running: what every route needing it answers (`503`, the
    /// state as a box words it: PROTOCOL.md, "The coding agents' state"); none while it runs.
    pub agents_away: Option<Value>,
    /// The engine still reading its providers: what its accounts answer (`503`,
    /// `providersReading`); none once they're read.
    pub providers_reading: Option<Value>,
    /// Whether Try Again (`kuvo/agents/start`) gets the bridge running.
    pub agents_start: bool,
    /// Sign-ins finish by themselves after a few asks (the app's `--stand-in`).
    pub finishes: bool,
    pub defer_pasted_codes: bool,
    /// The port on 127.0.0.1 an agent's page returns to, for a client elsewhere that asks to
    /// forward it (`browserReturn`): none, and its pages return nowhere a client can listen.
    pub return_port: Option<u16>,
    /// The computer being signed in turns every page return down.
    pub refuse_returns: bool,
    config: Value,
    /// This computer's modes (`kuvo/approval`): Full Access confirmed, the default.
    pub approval: super::work_bars::Here,
    browser: Value,
    pub(super) plan_notices: Result<Value, u16>,
    pub(super) plan_pending: bool,
    plan_operation: Option<String>,
    usage: Value,
    usage_version: u32,
    /// The sessions' archive choices (`autoArchiveDays`, `autoArchiveMerged`), as set; both off until then.
    archive: serde_json::Map<String, Value>,
    /// Your time zone, once picked (`kuvo/settings/clock`).
    zone: Option<String>,
    /// Your instructions for every session, as the setup keeps them.
    instructions: String,
    /// New sessions' agent and thinking here ("automatic": none chosen).
    new_agent: String,
    new_thinking: String,
    /// Your own rule for what the agent does without asking, by kind (`when-<kind>`).
    when: BTreeMap<String, String>,
    /// Sections a test added to `kuvo/settings`: each one's line there, and its page.
    more_sections: Vec<(Value, Value)>,
    /// Groups a test put after Usage's Notices (the caps the box draws there), as the box sends them.
    pub usage_groups: Vec<Value>,
    /// The caps it holds turns at (`pauseCaps`: `default`, `conversations`), once a test gives it
    /// some; it advertises `usage.pause-caps` then.
    pub caps: Option<Caps>,
    /// The activity card's switches chosen (Conversations, "Activity Card"), by section id.
    pub activity_card: BTreeMap<String, bool>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// Keeps them as an older box does, on its Conversations page.
    pub activity_older: bool,
    /// It runs on a rented sandbox: Advanced offers Cancel Sandbox, never Remove Kuvo.
    pub rented: bool,
    /// The anonymous usage switch, for all your computers (`kuvo/analytics`): on unless turned off.
    pub analytics_off: bool,
    /// Its note not shown yet: nothing sent, though it's on (`why: notShown`).
    pub analytics_unnoted: bool,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// A box from before the note (Kuvo Code beta.60): it says neither `noteDue` nor the note.
    pub analytics_before_note: bool,
    /// Its sections can't be read now (`503`).
    pub pages_down: bool,
    /// How this computer stands (`kuvo/settings/computer`).
    pub computer: Computer,
    /// Its MCP servers (`kuvo/settings/mcp`), listed once it's on.
    pub mcp: mcp::Mcp,
    /// Its Agents section (`kuvo/settings/agents`), listed once it's on.
    pub agent_settings: agents::Agents,
    /// Its Vault (`kuvo/settings/vault`), listed once it's on.
    pub vault: vault::Vault,
}

/// How the stand-in's computer stands, as its own settings page says it. All made up.
#[derive(Clone, Debug)]
pub struct Computer {
    /// "Let my devices connect".
    pub devices: bool,
    /// Keep this Mac awake while agents work, and on battery too.
    pub keeps_awake: bool,
    pub awake_on_battery: bool,
    /// Whether coding agents update themselves.
    pub agents_update: bool,
    pub version: String,
    pub updating: bool,
    /// Whether agents are at work.
    pub working: bool,
    /// How many times Restart and its update's button were pressed.
    pub restarted: u32,
    pub asked_to_update: u32,
    /// What macOS allows its helper (the stand-in's own, as `kuvo/box/permissions` says it).
    pub permissions: super::permissions::Permissions,
    /// Nobody is signed in on its screen, so nothing opens there.
    pub nobody_at_screen: bool,
    /// The permissions whose System Settings pane another computer opened on its screen.
    pub opened_panes: Vec<String>,
}

impl Default for Computer {
    fn default() -> Computer {
        Computer { devices: true, keeps_awake: true, awake_on_battery: true, agents_update: false, version: "1.0.0".into(), updating: false, working: false, restarted: 0, asked_to_update: 0, permissions: super::permissions::Permissions::default(), nobody_at_screen: false, opened_panes: Vec::new() }
    }
}

/// A section as the box lists it (`kuvo_protocol::settings_pages::sections`).
fn described(id: &str) -> Value {
    kuvo_protocol::settings_pages::sections::described(id).map(|section| section.listed(section.title)).unwrap_or_default()
}

/// Git, Worktrees, Storage and Archived Sessions as a Mac's box describes them to the app beside it,
/// from the definitions it describes them from (`kuvo_protocol::settings_pages`), with made-up
/// values; Storage as it's first measured where `measuring`.
pub fn described_pages(measuring: bool) -> Vec<(Value, Value)> {
    use kuvo_protocol::settings_pages::{archived, git, storage, worktrees};
    let git = git::page(&json!({ "pull_request_instructions": "Add a Testing section.\nLink the issue when the branch names one." }));
    const TREES: &str = "/Users/sam/.kuvo-code/data/opencode/worktree";
    // (The first unused: nothing in it that isn't committed, and its sessions archived.)
    let tree = |branch: &str, project: &str, sessions: u32, archived: u32| json!({ "branch": branch, "path": format!("{TREES}/{branch}"), "projectName": project, "sessions": sessions, "archived": archived, "uncommitted": false });
    let listed = json!({ "worktrees": [tree("kuvo/settings-look", "kuvo-ai", 2, 2), tree("kuvo/fix-sync", "api", 1, 0), tree("kuvo/onboarding", "kuvo-web", 1, 0)] });
    let worktrees = worktrees::page(&worktrees::Read {
        config: &json!({}),
        work: &json!({ "projectsFolder": "/Users/sam/Projects" }),
        places: &json!({ "default": TREES, "projects": [] }),
        listed: &listed,
        records: &json!({}),
        default_shown: "~/.kuvo-code/data/opencode/worktree".into(),
        expand: &str::to_owned,
    });
    let part = |id: &str, title: &str, bytes: u64| storage::Part { id: id.into(), title: title.into(), bytes, folders: Vec::new() };
    let other = storage::Part {
        folders: [("The engine", 180_000_000), ("Coding agents", 610_000_000), ("Tools", 240_000_000), ("Deleted, kept a while", 130_000_000), ("Caches", 40_000_000)].map(|(title, bytes)| (title.to_owned(), bytes)).to_vec(),
        ..part("other", "Other", 1_200_000_000)
    };
    let measured = storage::Measured {
        minutes_ago: None,
        total: 10_240_000_000,
        parts: vec![part("sessions", "Sessions", 1_210_000_000), part("worktrees", "Worktrees", 5_630_000_000), part("made", "Outputs", 1_210_000_000), part("browser", "Browser", 300_000_000), part("library", "Library", 640_000_000), part("logs", "Logs", 47_000_000), other],
    };
    // Sessions Clean Up deletes, each as read with its own warning; the archived ones' worktrees
    // were removed with changes kept to restore them, so what's asked first says those go too.
    let sessions = |name: &str, count: usize, archived: bool, message: &str| storage::Sessions {
        each: (1..=count).map(|n| json!({ "id": format!("{name}{n}"), "was": { "updated": 1_780_000_000_000_u64, "archived": archived, "running": false, "confirm": { "title": "Delete “Fix settings”?", "message": "This can’t be undone.", "label": "Delete" } } })).collect(),
        asks: json!({ "title": format!("Delete {count} sessions?"), "message": message, "label": "Delete" }),
    };
    let old = sessions("ses_old", 12, false, "Their messages and undo snapshots go too. This can’t be undone.");
    // Sessions' worktrees: nine safe to remove, five in use or not merged yet; sizes once measured.
    let trees = (0..14)
        .map(|n| storage::Tree {
            removal: json!({ "path": format!("{TREES}/kuvo/tree-{n}"), "was": { "uncommitted": false, "ahead": 0 } }),
            bytes: (!measuring).then_some(if n < 9 { 3_810_000_000 / 9 } else { 1_820_000_000 / 5 }),
            safe: n < 9,
        })
        .collect();
    let archived_sessions = sessions("ses_archived", 23, true, "Their messages and undo snapshots go too. The changes kept to restore their worktrees go too. This can’t be undone.");
    let storage = storage::page(&storage::Read {
        computer: "This Mac".into(),
        measured: (!measuring).then_some(measured),
        measuring,
        problem: None,
        unmeasured: false,
        home: storage::Folder { shown: "~/.kuvo-code".into(), bytes: (!measuring).then_some(10_240_000_000), opens: Some("file:///Users/sam/.kuvo-code".into()) },
        outside: Vec::new(),
        made: Ok(storage::Made { copies: 1_210_000_000, budget: 1_000_000_000, older: 805_306_368, low: None }),
        days: storage::AGE,
        old: Some(Ok(old)),
        trees: Some(Ok(storage::Trees { trees, ready: true })),
        archived: Some(Ok(storage::Archived { sessions: archived_sessions, bytes: (!measuring).then_some(310_000_000) })),
        logs: 47_000_000,
        downloads: Some(Ok(storage::Downloads { bytes: 42_000_000, count: 2, revision: "verified".into(), other: Some(12_000_000) })),
        library_limit: 5 * 1024 * 1024 * 1024,
    });
    let menu = json!({ "actions": [{ "id": "unarchive", "label": "Unarchive" }, { "id": "delete", "label": "Delete", "destructive": true }] });
    let session = archived::Session { id: "ses_settings".into(), title: Some("Fix settings".into()), updated: json!(1_794_665_520_000_u64), when: "Nov 14, 2026 at 4:12 PM".into(), menu };
    let groups = [archived::Group { kind: "project".into(), directory: "/Users/sam/Projects/kuvo-ai".into(), title: json!("Kuvo Code"), sessions: vec![session] }];
    let archived = archived::page(&groups, Some(&json!({ "title": "Delete 1 archived session?", "message": "Its conversation goes from this Mac, for good.", "label": "Delete" })));
    vec![(described("git"), git), (described("worktrees"), worktrees), (described("storage"), storage), (described("archived"), archived)]
}

/// A section with a row of every kind a box may describe (PROTOCOL.md, "A box's settings"), for
/// the kinds its own pages don't have yet: its line in `kuvo/settings`, and its page.
pub fn every_kind() -> (Value, Value) {
    let section = json!({ "id": "samples", "title": "Every Kind", "group": "System", "icon": "sliders", "line": "A row of each kind Kuvo may describe.", "keywords": ["proxy"] });
    let page = json!({ "id": "samples", "title": "Every Kind", "line": "A row of each kind Kuvo may describe, drawn from its description alone.", "groups": [
        { "id": "fields", "title": "Fields", "note": "Saved with Return, or as you leave the field.", "rows": [
            { "id": "proxy", "title": "Proxy", "line": "For what agents fetch.", "kind": "text", "value": "", "placeholder": "http://proxy.example:8080", "can": true },
            { "id": "keep", "title": "Keep sessions for", "line": "Days, before they’re archived.", "kind": "number", "value": 30, "min": 1, "max": 365, "can": true },
            { "id": "projects", "title": "Projects folder", "line": "Where new projects are made.", "kind": "folder", "value": "/home/sam/projects", "can": true },
            { "id": "token", "title": "Registry token", "line": "For private packages.", "kind": "secret", "set": true, "can": true },
            { "id": "key", "title": "Signing key", "kind": "secret", "set": false, "placeholder": "Paste a key", "can": true },
        ] },
        { "id": "more", "title": "More", "rows": [
            { "id": "reads", "title": "This month", "line": "What its plan allows.", "kind": "meter", "windows": [{ "title": "Requests", "used": 0.42, "resets": 1_794_900_000_000.0_f64 }] },
            { "id": "rules", "title": "Rules", "line": "For particular commands.", "kind": "open", "section": "permissions" },
            { "id": "docs", "title": "How it works", "kind": "open", "address": "https://www.kuvo.run/code/docs/settings/" },
            { "id": "check-proxy", "title": "Test the proxy", "line": "Check that agents can reach the registry.", "kind": "steps", "start": { "id": "start", "title": "Test…" } },
            { "id": "background", "title": "Keep working with the app closed", "kind": "custom", "name": "background-work", "can": { "why": "Only a Mac keeps working with the app closed." } },
            { "id": "later", "title": "Something newer", "line": "From a newer version of Kuvo.", "kind": "hologram" },
            { "id": "cache", "title": "Cache", "line": "1.2 GB of builds.", "kind": "actions", "actions": [{ "id": "clear", "title": "Clear…", "style": "destructive", "confirm": { "title": "Clear the cache?", "body": "The next build takes longer.", "button": "Clear" } }, { "id": "show", "title": "Show", "can": { "why": "A build is using it now." } }] },
        ] },
        { "id": "hosts", "title": "Hosts", "rows": [
            { "id": "hosts", "title": "Trusted hosts", "line": "Agents fetch from these without asking.", "kind": "list", "add": { "id": "add", "title": "Add…", "can": { "why": "Adding one isn’t offered from here yet." } }, "empty": "None yet.", "items": [] },
        ] },
    ] });
    (section, page)
}

/// What a sign-in under way comes to, when a test says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Complete,
    Failed,
    Expired,
}

fn integration(id: &str, name: &str, connections: Value, metadata: Value) -> Value {
    json!({ "id": id, "name": name, "methods": [], "connections": connections, "metadata": metadata })
}

fn ways(methods: Value, environment: Value, hint: &str) -> Value {
    json!({ "methods": methods, "environment": environment, "hint": hint })
}

fn signed_in(label: &str, method: &str) -> Value {
    json!([{ "type": "credential", "id": format!("cred_{}", label.len()), "method": method, "label": label }])
}

impl Default for Settings {
    fn default() -> Settings {
        let engine = vec![
            integration("github-copilot", "GitHub Copilot", signed_in("sam-codes", "oauth"), json!({})),
            integration("openrouter", "OpenRouter", signed_in("Team key", "key"), json!({})),
            integration("gitlab", "GitLab Duo", signed_in("sam", "oauth"), json!({})),
            integration("anthropic", "Anthropic", json!([]), json!({})),
            integration("openai", "OpenAI", json!([]), json!({})),
            integration("amazon-bedrock", "Amazon Bedrock", json!([]), json!({})),
            integration("deepseek", "DeepSeek", json!([]), json!({})),
            integration("groq", "Groq", json!([]), json!({})),
            integration("mistral", "Mistral", json!([]), json!({})),
            // Its page turns every sign-in down (`access_denied`), for what a failure shows.
            integration("poe", "Poe", json!([]), json!({})),
            // A web search service, an MCP server's sign-in and the engine's own way to Claude's
            // plan, which the engine lists too: the box says Accounts doesn't list them.
            integration("tavily", "Tavily", json!([]), json!({})),
            integration("linear", "Linear", json!([]), json!({ "source": "mcp" })),
            integration("claude-agent", "Claude Agent", json!([]), json!({})),
        ];
        let agents = vec![
            integration("claude-code", "Claude Code", signed_in("sam@example.com", "oauth"), json!({ "addedAccounts": true, "agent": "claude", "installed": true, "version": "2.4.1", "remoteSignIn": true, "accountName": "Claude Code · Ultra · sam@example.com", "accountShortName": "Ultra · sam@example.com", "plan": "Ultra" })),
            integration("claude-code@w0rk1a2b", "Claude Code · Work", signed_in("sam@studio.example", "oauth"), json!({ "addedAccounts": true, "agent": "claude", "installed": true, "version": "2.4.1", "accountID": "w0rk1a2b", "accountLabel": "Work", "remoteSignIn": true, "accountName": "Claude Code · Max · sam@studio.example · Work", "accountShortName": "Max · sam@studio.example · Work", "plan": "Max" })),
            integration("codex-cli", "Codex", signed_in("sam@example.com", "oauth"), json!({ "addedAccounts": true, "agent": "codex", "installed": true, "version": "0.98.0", "signsOut": true, "signOutShared": true, "remoteSignIn": true })),
            integration("antigravity", "Antigravity", signed_in("sam@example.com", "oauth"), json!({ "addedAccounts": true, "agent": "antigravity", "installed": true, "signInEnded": true, "remoteSignIn": true })),
            integration("cursor", "Cursor", json!([]), json!({ "addedAccounts": true, "agent": "cursor", "installed": true, "version": "1.9.0", "remoteSignIn": true })),
            integration("grok-cli", "Grok", json!([]), json!({ "addedAccounts": true, "agent": "grok", "installed": false, "install": "npm install -g @stand-in/grok-cli", "remoteSignIn": true })),
            // Its accounts are the engine's providers it's signed in to.
            integration("opencode-agent", "OpenCode", json!([]), json!({ "agent": "opencode", "programOnly": true, "installed": true, "version": "2.4.4" })),
        ];
        let mut all = BTreeMap::new();
        let browser_sign_in = json!([{ "type": "oauth", "id": "browser", "label": "Sign in" }]);
        for agent in ["claude-code", "claude-code@w0rk1a2b", "antigravity", "grok-cli"] {
            all.insert(format!("agents:{agent}"), ways(browser_sign_in.clone(), json!([]), "Sign in"));
        }
        for agent in ["codex-cli", "cursor"] {
            all.insert(format!("agents:{agent}"), ways(json!([{ "type": "oauth", "id": "browser", "label": "Sign in" }, { "type": "key", "label": "API key" }]), json!([]), "Sign in"));
        }
        let region = json!([{ "key": "region", "type": "text", "label": "Region", "default": "us-east-1" }]);
        all.insert("github-copilot".into(), ways(json!([{ "type": "oauth", "id": "device", "label": "Sign in with GitHub" }]), json!([]), "Sign in with GitHub"));
        all.insert("openrouter".into(), ways(json!([{ "type": "key", "label": "API key" }]), json!([]), "API key"));
        all.insert("gitlab".into(), ways(json!([{ "type": "oauth", "id": "browser", "label": "Login with GitLab" }]), json!([]), "Sign in with GitLab"));
        all.insert(
            "anthropic".into(),
            ways(json!([{ "type": "oauth", "id": "max", "label": "Claude Pro/Max" }, { "type": "oauth", "id": "console", "label": "Create an API Key" }, { "type": "key", "label": "Manually enter API Key" }, { "type": "oauth", "id": "legacy-device", "label": "Device code (legacy)", "legacy": true }]), json!(["ANTHROPIC_API_KEY"]), "Claude Pro/Max"),
        );
        all.insert("openai".into(), ways(json!([{ "type": "key", "label": "Use an API key" }]), json!(["OPENAI_API_KEY"]), "API key"));
        all.insert("amazon-bedrock".into(), ways(json!([{ "type": "external", "id": "aws", "label": "AWS credentials on this computer", "form": region }, { "type": "key", "label": "Bedrock API key", "form": region }]), json!(["AWS_ACCESS_KEY_ID", "AWS_PROFILE"]), "Connect"));
        all.insert("deepseek".into(), ways(json!([{ "type": "key", "label": "Use an API key" }]), json!(["DEEPSEEK_API_KEY"]), "API key"));
        all.insert("groq".into(), ways(json!([]), json!(["GROQ_API_KEY"]), "Connect"));
        all.insert("mistral".into(), ways(json!([{ "type": "key", "label": "Use an API key" }]), json!(["MISTRAL_API_KEY"]), "API key"));
        all.insert("poe".into(), ways(json!([{ "type": "oauth", "id": "device", "label": "Sign in" }]), json!([]), "Sign in"));
        all.insert("tavily".into(), ways(json!([{ "type": "key", "label": "API key" }]), json!([]), "API key"));
        Settings {
            engine,
            agents,
            waiting: Vec::new(),
            ways: all,
            ended: vec!["gitlab".into()],
            said: BTreeMap::new(),
            attempts: BTreeMap::new(),
            next: 1,
            agents_away: None,
            providers_reading: None,
            agents_start: true,
            finishes: false,
            return_port: None,
            refuse_returns: false,
            defer_pasted_codes: false,
            config: json!({ "$schema": "https://opencode.ai/config.json", "model": "anthropic/claude-sonnet-5-5", "agents": { "title": { "model": "google/gemini-3-pro" } } }),
            approval: super::work_bars::Here::default(),
            browser: json!({ "searchEngine": "duckDuckGo", "searchEngines": [{ "id": "google", "title": "Google" }, { "id": "duckDuckGo", "title": "DuckDuckGo" }, { "id": "bing", "title": "Bing" }, { "id": "brave", "title": "Brave Search" }, { "id": "kagi", "title": "Kagi" }, { "id": "ecosia", "title": "Ecosia" }], "tidiesAgentTabs": true, "offersToSave": true, "never": ["bank.example", "intranet.example"] }),
            plan_notices: Ok(json!({"revision":"first","fields":{},"choices":[],"deleted":false,"owner":"main","stale":false})),
            plan_pending: false,
            plan_operation: None,
            usage: json!({ "underTenPercent": true, "healthyToClose": false, "closeToRunningOut": true }),
            usage_version: 3,
            archive: Default::default(),
            zone: None,
            instructions: String::new(),
            new_agent: "automatic".into(),
            new_thinking: "automatic".into(),
            when: BTreeMap::new(),
            more_sections: Vec::new(),
            usage_groups: Vec::new(),
            caps: None,
            activity_card: BTreeMap::new(),
            activity_older: false,
            rented: false,
            analytics_off: false,
            analytics_unnoted: false,
            analytics_before_note: false,
            pages_down: false,
            computer: Computer::default(),
            mcp: mcp::Mcp::default(),
            agent_settings: agents::Agents::default(),
            vault: vault::Vault::default(),
        }
    }
}

fn path_part(part: &str) -> String {
    super::percent_decode(part)
}

impl Settings {
    /// The anonymous usage switch as `kuvo/analytics` answers it (sending, unless its note is unshown).
    fn analytics(&self) -> Value {
        let mut said = json!({ "enabled": !self.analytics_off, "noted": !self.analytics_unnoted, "noteDue": !self.analytics_off && self.analytics_unnoted, "sending": !self.analytics_off && !self.analytics_unnoted, "setupWide": true, "log": "/tmp/kuvo-stand-in/analytics.jsonl", "list": "https://kuvo.run/privacy#usage-data", "note": { "title": "Anonymous usage data", "words": "Kuvo shares anonymous usage counts, never your prompts, code or files.", "more": "Learn more →", "keepOn": "Keep On", "turnOff": "Turn Off", "closesAfterMs": 120_000 } });
        if self.analytics_unnoted {
            said["why"] = json!("notShown");
        }
        if self.analytics_before_note {
            for field in ["noteDue", "list", "note"] {
                said.as_object_mut().expect("an object").remove(field);
            }
        }
        said
    }

    /// A new computer: no coding agent's program is installed and nothing is signed in.
    pub fn nothing_installed(&mut self) {
        for agent in &mut self.agents {
            agent["connections"] = json!([]);
            agent["metadata"]["installed"] = json!(false);
            agent["metadata"]["install"] = json!("npm install -g @stand-in/agent");
            if let Some(metadata) = agent["metadata"].as_object_mut() {
                metadata.remove("signInEnded");
                metadata.remove("version");
            }
        }
        // (An account you added goes with its sign-in.)
        self.agents.retain(|agent| !agent["id"].as_str().is_some_and(|id| id.contains('@')));
        for account in &mut self.engine {
            account["connections"] = json!([]);
        }
        self.ended.clear();
    }

    /// More coding agents listed (each id and name), installed and signed out, as one more kind
    /// of agent would be.
    pub fn more_coding_agents(&mut self, more: &[(&str, &str)]) {
        for (id, name) in more {
            self.agents.push(integration(id, name, json!([]), json!({ "addedAccounts": true, "agent": id, "installed": true, "version": "1.0.0", "remoteSignIn": true })));
        }
    }

    /// Each coding agent ready (installed and signed in), signed out (installed) or not installed,
    /// by its own account's id (one not named isn't installed); the accounts added beside them go.
    /// OpenCode is ready by its providers: they're signed out where it isn't ready.
    pub fn agents_stand(&mut self, ready: &[&str], signed_out: &[&str]) {
        self.agents.retain(|agent| !agent["id"].as_str().is_some_and(|id| id.contains('@')));
        for agent in &mut self.agents {
            let id = agent["id"].as_str().unwrap_or_default().to_owned();
            let (is_ready, installed) = (ready.contains(&id.as_str()), ready.contains(&id.as_str()) || signed_out.contains(&id.as_str()));
            let opencode = id == "opencode-agent";
            agent["connections"] = if is_ready && !opencode { signed_in("sam@example.com", "oauth") } else { json!([]) };
            agent["metadata"]["installed"] = json!(installed);
            if let Some(metadata) = agent["metadata"].as_object_mut() {
                metadata.remove("signInEnded");
                if installed {
                    metadata.remove("install");
                } else {
                    metadata.insert("install".into(), json!("npm install -g @stand-in/agent"));
                }
            }
            if opencode && !is_ready {
                for account in &mut self.engine {
                    account["connections"] = json!([]);
                }
            }
        }
    }

    /// The plans that need you, as a box says them in `kuvo/setup/ready` (`needsYou`): those
    /// Accounts lists, not added beside an agent's own, whose sign-in ended or says something's
    /// wrong, the coding agents' first; none where a side can't say.
    pub fn needs_you(&mut self) -> Option<Vec<String>> {
        let mut needing = Vec::new();
        for agents in [true, false] {
            let query = move |name: &str| (agents && name == "agents").then(|| "1".to_owned());
            // (Accounts say nothing by the computer's name or where the app runs.)
            let (status, said) = self.answer("GET", "kuvo/sign-in/accounts", &query, &Value::Null, super::NAME, true)?;
            if status != 200 {
                return None;
            }
            for account in said["accounts"].as_array().into_iter().flatten() {
                if account["listed"] == true && account["plan"] == true && account["added"] != true && (account["state"] == "ended" || account["state"] == "problem") {
                    needing.extend(account["id"].as_str().map(str::to_owned));
                }
            }
        }
        Some(needing)
    }

    /// The coding agents' accounts as the welcome's rows are made from (each with its name, and
    /// `removed` where it was taken out here), and whether one of OpenCode's providers is signed in
    /// (none where they can't be read); none where the agents can't be read.
    pub fn welcome_agents(&mut self) -> Option<(Vec<Value>, Option<bool>)> {
        let agents_query = |name: &str| (name == "agents").then(|| "1".to_owned());
        let (status, said) = self.answer("GET", "kuvo/sign-in/accounts", &agents_query, &Value::Null, super::NAME, true)?;
        if status != 200 {
            return None;
        }
        let agents = said["accounts"]
            .as_array()?
            .iter()
            .filter(|row| row["listed"] == true)
            .filter_map(|row| {
                let account = self.agents.iter().find(|each| each["id"] == row["id"])?;
                let mut row = row.clone();
                row["name"] = account["name"].clone();
                if account["metadata"]["removed"] == true {
                    row["removed"] = json!(true);
                }
                Some(row)
            })
            .collect();
        let engine_ready = match self.answer("GET", "kuvo/sign-in/accounts", &|_| None, &Value::Null, super::NAME, true) {
            Some((200, said)) => Some(said["accounts"].as_array().is_some_and(|accounts| accounts.iter().any(|row| row["listed"] == true && row["kind"] == "provider" && row["id"] != "github-work-queue" && row["state"] == "signedIn"))),
            // (OpenCode's providers can't be read just now.)
            _ => None,
        };
        Some((agents, engine_ready))
    }

    /// Every sign-in there is works: none has ended.
    pub fn all_well(&mut self) {
        for agent in &mut self.agents {
            if let Some(metadata) = agent["metadata"].as_object_mut() {
                metadata.remove("signInEnded");
            }
        }
        self.ended.clear();
    }

    /// Every sign-in under way ends so.
    pub fn end_sign_ins(&mut self, ending: Ending, message: Option<&str>) {
        let attempts: Vec<String> = self.attempts.iter().filter(|(_, attempt)| attempt.status["status"] == "pending").map(|(id, _)| id.clone()).collect();
        for id in attempts {
            self.end(&id, ending, message);
        }
    }

    /// Forgets every sign-in under way, as an engine that started over does (its status: `404`).
    pub fn forget_sign_ins(&mut self) {
        self.attempts.clear();
    }

    /// From now on, a sign-in's status carries this device code, as the bridge says it once its
    /// page is ready.
    pub fn set_user_code(&mut self, code: &str) {
        for attempt in self.attempts.values_mut() {
            attempt.status["userCode"] = json!(code);
        }
    }

    fn end(&mut self, id: &str, ending: Ending, message: Option<&str>) {
        let Some(attempt) = self.attempts.get_mut(id) else { return };
        let (agents, account) = (attempt.agents, attempt.account.clone());
        attempt.status = match ending {
            Ending::Complete => json!({ "status": "complete" }),
            Ending::Failed => json!({ "status": "failed", "message": message, "failure": failure(message) }),
            Ending::Expired => json!({ "status": "expired", "failure": "The sign-in timed out. Try again." }),
        };
        if ending == Ending::Complete {
            self.connect(agents, &account, "oauth", "Signed in");
        }
    }

    fn list(&mut self, agents: bool) -> &mut Vec<Value> {
        if agents { &mut self.agents } else { &mut self.engine }
    }

    fn connect(&mut self, agents: bool, account: &str, method: &str, label: &str) {
        if let Some(found) = self.list(agents).iter_mut().find(|each| each["id"] == account) {
            found["connections"] = json!([{ "type": "credential", "id": "cred_new", "method": method, "label": label }]);
            if let Some(metadata) = found["metadata"].as_object_mut() {
                metadata.remove("signInEnded");
            }
        }
        self.ended.retain(|ended| ended != account);
    }

    /// Its answer to a route that needs the coding agents' bridge, while that isn't running (`503`
    /// with their state), and to Try Again (`POST kuvo/agents/start`): `200 {}` once it runs (where
    /// the test lets it), else their state as it is.
    pub fn agents_away_answer(&mut self, method: &str, route: &str, query: &dyn Fn(&str) -> Option<String>) -> Option<(u16, Value)> {
        if route == "kuvo/agents/start" {
            if method != "POST" {
                return Some((405, json!({ "message": "Use POST." })));
            }
            if self.agents_start {
                self.agents_away = None;
            }
            return Some(self.agents_away.clone().map_or((200, json!({})), |away| (503, away)));
        }
        let needs_bridge = route.starts_with("kuvo/agents/") || route.starts_with("kuvo/groups") || route.starts_with("kuvo/artifacts") || (route.starts_with("kuvo/sign-in/") && query("agents").as_deref() == Some("1"));
        self.agents_away.clone().filter(|_| needs_bridge).map(|away| (503, away))
    }

    fn ways_of(&self, agents: bool, account: &str) -> Option<Value> {
        let key = if agents { format!("agents:{account}") } else { account.to_owned() };
        self.ways.get(&key).cloned()
    }

    /// Its answer to `method route` (`query`: a query value by name), if it's one of these routes.
    pub fn answer(&mut self, method: &str, route: &str, query: &dyn Fn(&str) -> Option<String>, body: &Value, name: &str, here: bool) -> Option<(u16, Value)> {
        if route == "kuvo/data/edits/outbox" {
            let mut entries = vec![];
            if self.plan_pending
                && let Some(operation) = &self.plan_operation
            {
                entries.push(
                    json!({"ref":{"kind":"setupUsageNotices"},"owner":"main","receipt":{"operation":operation,"status":"pending","message":"Saved here."}}),
                );
            }
            return Some((200, json!({"entries":entries})));
        }
        if route == "kuvo/data/edits" {
            let view = match &mut self.plan_notices {
                Ok(view) => view,
                Err(status) => return Some((*status, json!({"message":"Name the record to edit."}))),
            };
            if method == "GET" && query("kind").as_deref() == Some("setupUsageNotices") {
                return Some((200, view.clone()));
            }
            if method == "POST" && body["ref"]["kind"] == "setupUsageNotices" && body["baseRevision"] == view["revision"] {
                let operation = &body["operation"];
                if self.plan_pending {
                    self.plan_operation = operation.as_str().map(str::to_owned);
                    return Some((202, json!({"operation":operation,"status":"pending","message":"Saved here."})));
                }
                if let Some(fields) = body["fields"].as_object() {
                    view["fields"].as_object_mut()?.extend(fields.clone());
                } else {
                    let choice = view["choices"][0].clone();
                    assert_eq!(choice["id"], body["resolve"]["id"]);
                    view["fields"][choice["field"].as_str()?] = choice[body["resolve"]["use"].as_str()?].clone();
                    view["choices"] = json!([]);
                }
                view["revision"] = json!("next");
                return Some((200, json!({"operation":operation,"status":"committed","revision":"next","choices":[]})));
            }
        }
        if (method, route) == ("POST", "kuvo/sign-in/action") {
            let account = query("integration")?;
            let side = if query("agents").as_deref() == Some("1") { "kuvo/agents/api" } else { "api" };
            let base = format!("{side}/integration/{}/connect", kuvo_box::paths::segment(&account));
            let attempt = || body["attempt"].as_str().map(kuvo_box::paths::segment);
            let (method, route) = match body["action"].as_str()? {
                "addKey" => ("POST", format!("{base}/key")),
                "external" => ("POST", format!("{base}/external")),
                "complete" => ("POST", format!("{base}/oauth/{}/complete", attempt()?)),
                "cancel" => ("DELETE", format!("{base}/oauth/{}", attempt()?)),
                _ => return Some((400, json!({ "message": "Name the sign-in action and what it needs." }))),
            };
            let mut action = body.clone();
            if let Some(fields) = action.as_object_mut() {
                fields.remove("action");
                fields.remove("attempt");
            }
            return self.answer(method, &route, query, &action, name, here);
        }
        let segments: Vec<&str> = route.split('/').collect();
        if let Some(answer) = self.vault_answer(method, &segments, body) {
            return Some(answer);
        }
        if let Some(answer) = self.pages_answer(method, &segments, query("q").as_deref(), body, name, here) {
            return Some(answer);
        }
        let agents_side = route.starts_with("kuvo/agents/api/");
        let api: Vec<&str> = if agents_side { segments[3..].to_vec() } else if route.starts_with("api/") { segments[1..].to_vec() } else { Vec::new() };
        if agents_side && let Some(away) = &self.agents_away {
            return Some((503, away.clone()));
        }
        if agents_side && api.as_slice() == ["kuvo", "accounts"] && method == "POST" {
            let provider = body["provider"].as_str().unwrap_or_default();
            let Some(mut account) = self.agents.iter().find(|each| each["id"] == provider).cloned() else {
                return Some((404, json!({ "message": "No such agent." })));
            };
            self.next += 1;
            let id = format!("{}@added{}", provider.split('@').next().unwrap_or(provider), self.next);
            account["id"] = json!(id);
            account["metadata"]["accountID"] = json!(format!("added{}", self.next));
            account["connections"] = json!([]);
            if let Some(ways) = self.ways_of(true, provider) { self.ways.insert(format!("agents:{id}"), ways); }
            self.agents.push(account);
            return Some((200, json!({ "data": { "providerID": id } })));
        }
        if agents_side && let [ "kuvo", action @ ("accounts" | "updates"), id ] = api.as_slice() {
            let id = path_part(id);
            match (method, *action) {
                ("PATCH", "accounts") => {
                    let Some(account) = self.agents.iter_mut().find(|each| each["id"] == id) else {
                        return Some((404, json!({ "message": "No such account." })));
                    };
                    let original = account["name"].as_str().unwrap_or_default();
                    let name = original.split_once(" · ").map_or(original, |(base, _)| base);
                    let label = body["label"].as_str().unwrap_or_default();
                    account["name"] = json!(format!("{name} · {label}"));
                    account["metadata"]["accountLabel"] = json!(label);
                    return Some((200, json!({})));
                }
                ("POST", "updates") => {
                    let Some(account) = self.agents.iter_mut().find(|each| each["id"] == id) else {
                        return Some((404, json!({ "message": "No such agent." })));
                    };
                    account["metadata"]["programUpdate"] = json!({ "state": "updating", "at": 1 });
                    return Some((200, json!({ "data": { "updating": [id] } })));
                }
                _ => {}
            }
        }
        if agents_side && api.len() == 3 && api[0..2] == ["kuvo", "accounts"] && method == "DELETE" {
            let account = path_part(api[2]);
            // An agent's own account: the agent taken out of Kuvo Code here, as the box does: never
            // signed out, its program left where it is, accounts you added hidden with it.
            if !account.contains('@') && query("onlyUnsigned").is_none() {
                let prefix = format!("{account}@");
                let (added, kept): (Vec<Value>, Vec<Value>) = std::mem::take(&mut self.agents).into_iter().partition(|each| each["id"].as_str().is_some_and(|id| id.starts_with(&prefix)));
                self.agents = kept;
                self.waiting.extend(added);
                let Some(agent) = self.agents.iter_mut().find(|each| each["id"] == account.as_str()) else {
                    return Some((404, json!({ "message": "No such account." })));
                };
                agent["metadata"]["removed"] = json!(true);
                return Some((200, json!({})));
            }
            self.agents.retain(|each| each["id"] != account.as_str() || (query("onlyUnsigned").as_deref() == Some("1") && each["connections"].as_array().is_some_and(|connections| !connections.is_empty())));
            return Some((200, json!({})));
        }
        if !api.is_empty()
            && let Some(answer) = self.integration_answer(method, agents_side, &api, body)
        {
            return Some(answer);
        }
        let answer = match (method, segments.as_slice()) {
            ("GET", ["kuvo", "accounts", "catalog"]) => {
                let mut catalog = json!({});
                for (agents, key, down) in [(true, "agents", "agentsDown"), (false, "engine", "engineDown")] {
                    let query = |name: &str| (agents && name == "agents").then(|| "1".to_owned());
                    let (status, said) = self.answer("GET", "kuvo/sign-in/accounts", &query, body, name, here)?;
                    if status == 503 {
                        catalog[key] = json!([]);
                        catalog[down] = said;
                        continue;
                    }
                    let raw = if agents { &self.agents } else { &self.engine };
                    let rows: Vec<Value> = said["accounts"].as_array()?.iter().filter(|row| row["listed"] == true).filter_map(|row| {
                        let account = raw.iter().find(|each| each["id"] == row["id"])?;
                        let mut row = row.clone();
                        row["name"] = account["name"].clone();
                        // Only what the catalog says of an account: its label, version and update.
                        let said = &account["metadata"];
                        let mut metadata = json!({});
                        for name in ["accountLabel", "version"] {
                            if said[name].is_string() {
                                metadata[name] = said[name].clone();
                            }
                        }
                        if let Some(update) = said["programUpdate"].as_object() {
                            metadata["programUpdate"] = update.iter().filter(|(name, _)| matches!(name.as_str(), "state" | "version" | "message" | "reason")).map(|(name, value)| (name.clone(), value.clone())).collect::<Map<_, _>>().into();
                        }
                        row["metadata"] = metadata;
                        row["section"] = json!(if agents && said["removed"] == true { "addCodingAgent" } else if agents { "codingAgents" } else if row["state"] == "signedOut" { "addProvider" } else { "providers" });
                        Some(row)
                    }).collect();
                    catalog[key] = json!(rows);
                }
                // Accounts' rows as one list, as the box makes them.
                if query("layout").as_deref() == Some("rows") {
                    let agents = catalog["agents"].as_array().cloned().unwrap_or_default();
                    let engine = catalog.get("engineDown").is_none().then(|| catalog["engine"].as_array().cloned().unwrap_or_default());
                    let (rows, apart) = rows_together(agents, engine);
                    catalog["agents"] = json!(rows);
                    catalog["engine"] = json!(apart);
                    catalog["layout"] = json!("rows");
                }
                (200, catalog)
            }
            ("GET", ["kuvo", "sign-in", "accounts"]) => {
                let agents = query("agents").is_some();
                if agents && let Some(away) = &self.agents_away {
                    return Some((503, away.clone()));
                }
                if !agents && let Some(reading) = &self.providers_reading {
                    return Some((503, reading.clone()));
                }
                let list = if agents { &self.agents } else { &self.engine };
                let accounts: Vec<Value> = list
                    .iter()
                    .filter_map(|each| {
                        let id = each["id"].as_str()?;
                        let mut ways = self.ways_of(agents, id).unwrap_or_else(|| ways(json!([]), json!([]), "Connect"));
                        ways["id"] = json!(id);
                        // What it is, whether Accounts lists it, and its mark, as the box decides.
                        let (kind, listed) = kind_of(each, agents);
                        ways["kind"] = json!(kind);
                        ways["listed"] = json!(listed);
                        ways["plan"] = json!(is_plan(&ways));
                        if let Some(service) = service_of(each, agents) {
                            ways["service"] = json!(service);
                        }
                        // How it stands and what can be done with it: the saved sign-in in use
                        // of a plan whose sign-in ended is the one that did.
                        let ended = (!agents && self.ended.iter().any(|ended| ended == id)).then(|| each["connections"][0]["id"].as_str()).flatten();
                        let mut said = said_of(each, &ways, agents, ended, COMPUTER);
                        if let Some(set) = self.said.get(id).and_then(Value::as_object) {
                            for (key, value) in set {
                                said[key] = value.clone();
                            }
                        }
                        for key in ["state", "line", "actions", "connections"] {
                            ways[key] = said[key].clone();
                        }
                        if said["added"] == true {
                            ways["added"] = json!(true);
                        }
                        Some(ways)
                    })
                    .collect();
                (200, json!({ "accounts": accounts }))
            }
            // OpenCode's row: its providers to choose from, as the box offers them.
            ("GET", ["kuvo", "sign-in", "methods"]) if query("agents").is_some() && query("integration").as_deref() == Some("opencode-agent") => {
                let (status, said) = self.answer("GET", "kuvo/sign-in/accounts", &|_| None, body, name, here)?;
                if status != 200 {
                    return Some((status, said));
                }
                let choices: Vec<Value> = said["accounts"].as_array()?.iter().filter(|account| account["listed"] == true && account["kind"] == "provider").filter_map(|account| {
                    let raw = self.engine.iter().find(|each| each["id"] == account["id"])?;
                    let actions = account["actions"].as_array()?;
                    let title = ["addAnother", "signIn", "signInAgain"].iter().find_map(|id| actions.iter().find(|action| action["id"] == *id)?["sheetTitle"].as_str())?;
                    let mut choice = json!({ "id": account["id"], "name": raw["name"], "side": "engine", "line": account["line"], "sheetTitle": title });
                    if account["service"].is_string() {
                        choice["service"] = account["service"].clone();
                    }
                    Some(choice)
                }).collect();
                (200, json!({ "methods": [], "environment": [], "hint": "", "choices": choices }))
            }
            ("GET", ["kuvo", "sign-in", "methods"]) => {
                let account = query("integration").unwrap_or_default();
                match self.ways_of(query("agents").is_some(), &account) {
                    Some(ways) => (200, ways),
                    None => (404, json!({ "message": "There’s no such account here." })),
                }
            }
            ("POST", ["kuvo", "sign-in", "start"]) => {
                let (agents, account) = (query("agents").is_some(), query("integration").unwrap_or_default());
                if agents && let Some(away) = &self.agents_away {
                    return Some((503, away.clone()));
                }
                if account.is_empty() || body["methodID"].as_str().is_none_or(str::is_empty) {
                    return Some((400, json!({ "message": "Say which account (integration) and which way in (methodID)." })));
                }
                if !self.list(agents).iter().any(|each| each["id"] == account.as_str()) {
                    return Some((404, json!({ "message": "There’s no such account here." })));
                }
                (200, self.start(agents, &account, body))
            }
            // A return pasted or forwarded: taken where it's the one its sign-in named.
            ("POST", ["kuvo", "sign-in", "return"]) => {
                let attempt = body["attempt"].as_str().unwrap_or_default().to_owned();
                let named = self.attempts.get(&attempt).filter(|found| found.status["status"] == "pending").and_then(|found| found.status["returnToBox"].as_str().map(|to| (to.to_owned(), format!("state=stand-in-{attempt}"))));
                match (named, body["url"].as_str()) {
                    (Some((to, state)), Some(url)) if !self.refuse_returns && url.starts_with(&to) && url.contains(&state) && url.contains("code=") => {
                        self.end(&attempt, Ending::Complete, None);
                        // (The status the return page answered the box with.)
                        (200, json!({ "status": 200 }))
                    }
                    _ => (400, json!({ "message": "Paste the address from this sign-in, or start again." })),
                }
            }
            ("GET", ["kuvo", "sign-in", "status"]) => {
                let attempt = query("attempt").unwrap_or_default();
                let Some(found) = self.attempts.get_mut(&attempt) else { return Some((404, json!({ "message": "That sign-in isn’t known here." }))) };
                found.asked += 1;
                if self.finishes && found.asked >= 3 && found.status["status"] == "pending" {
                    self.end(&attempt, Ending::Complete, None);
                }
                (200, self.attempts[&attempt].status.clone())
            }
            ("GET", ["kuvo", "accounts", "ended"]) => (200, json!({ "providers": self.ended })),
            ("POST", ["kuvo", "accounts", provider, "forget"]) => {
                let provider = path_part(provider);
                match self.engine.iter_mut().find(|each| each["id"] == provider.as_str()) {
                    Some(found) => {
                        found["connections"] = json!([]);
                        self.ended.retain(|ended| *ended != provider);
                        (200, json!({}))
                    }
                    None => (404, json!({ "message": "That isn’t a plan here." })),
                }
            }
            ("GET", ["kuvo", "config"]) => (200, self.config.clone()),
            ("GET", ["kuvo", "analytics"]) => (200, self.analytics()),
            ("PUT", ["kuvo", "analytics"]) => match (body["enabled"].as_bool(), body["noted"] == json!(true)) {
                (None, false) => (400, json!({ "message": "Say whether analytics are on, or that the note was shown." })),
                (enabled, noted) => {
                    if let Some(enabled) = enabled {
                        self.analytics_off = !enabled;
                    }
                    if noted {
                        self.analytics_unnoted = false;
                    }
                    (200, self.analytics())
                }
            },
            ("POST", ["kuvo", "analytics", "events"]) => (202, json!({ "taken": body["events"].as_array().map_or(0, Vec::len) })),
            ("PATCH", ["kuvo", "config"]) => {
                for change in body["changes"].as_array().cloned().unwrap_or_default() {
                    let path: Vec<String> = change["path"].as_array().map(|parts| parts.iter().filter_map(|part| part.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                    let now = path.iter().try_fold(&self.config, |value, key| value.get(key)).cloned().unwrap_or(Value::Null);
                    if change.get("was").is_some() && change["was"] != now {
                        return Some((409, json!({ "message": "This setting changed on its computer since. Read it again." })));
                    }
                    set_at(&mut self.config, &path, change["value"].clone());
                }
                (200, self.config.clone())
            }
            ("GET", ["kuvo", "approval"]) => (200, self.approval.answer()),
            // (Full Access confirmed on this computer, from a composer's mode menu; your other
            // computers' starts, from Settings.)
            ("PATCH", ["kuvo", "approval"]) => {
                let (full, others) = (body.get("fullAccess").and_then(Value::as_bool), body.get("otherComputers").and_then(Value::as_bool));
                if full.is_none() && others.is_none() {
                    return Some((400, json!({ "message": "Say otherComputers as true or false." })));
                }
                if let Some(full) = full {
                    self.approval.full_access = full;
                }
                if let Some(allowed) = others {
                    self.approval.other_computers = allowed;
                }
                (200, self.approval.answer())
            }
            ("GET", ["kuvo", "browser", "settings"]) => (200, self.browser.clone()),
            ("PATCH", ["kuvo", "browser", "settings"]) => {
                if let Some(engine) = body.get("searchEngine").and_then(Value::as_str) {
                    let known = self.browser["searchEngines"].as_array().is_some_and(|engines| engines.iter().any(|each| each["id"] == engine));
                    if !known {
                        return Some((400, json!({ "message": "That isn’t a search engine the browser knows." })));
                    }
                }
                for key in ["searchEngine", "tidiesAgentTabs", "offersToSave", "never"] {
                    if let Some(value) = body.get(key) {
                        self.browser[key] = value.clone();
                    }
                }
                (200, self.browser.clone())
            }
            ("GET", ["kuvo", "agents", "api", "kuvo", "usage", "settings"]) if query("conversation").is_some() && self.caps.is_some() => {
                let conversation = query("conversation").unwrap_or_default();
                let caps = self.caps.as_ref()?;
                match &caps.fails {
                    Some(words) => (503, json!({ "message": words })),
                    None => (200, caps.answer(&conversation)),
                }
            }
            ("PUT", ["kuvo", "agents", "api", "kuvo", "usage", "settings"]) if query("conversation").is_some() && self.caps.is_some() => {
                let conversation = query("conversation").unwrap_or_default();
                let caps = self.caps.as_mut()?;
                match caps.change(&conversation, body) {
                    Ok(()) => (200, caps.answer(&conversation)),
                    Err((status, message)) => (status, json!({ "message": message })),
                }
            }
            ("GET", ["kuvo", "agents", "api", "kuvo", "usage", "settings"]) => (200, self.usage_answer(&[])),
            ("PUT", ["kuvo", "agents", "api", "kuvo", "usage", "settings"]) => {
                // (The notices are one part with a version; each archive choice stands alone.)
                let based = body.pointer("/based/notifications").and_then(Value::as_str).map(str::to_owned);
                if body.get("notifications").is_some() && based.as_deref() != Some(self.usage_version().as_str()) {
                    return Some((200, self.usage_answer(&["notifications"])));
                }
                if let Some(part) = body.get("notifications") {
                    self.usage = part.clone();
                    self.usage_version += 1;
                }
                for key in ["autoArchiveDays", "autoArchiveMerged"] {
                    if let Some(value) = body.get(key) {
                        self.archive.insert(key.to_owned(), value.clone());
                    }
                }
                (200, self.usage_answer(&[]))
            }
            _ => return None,
        };
        Some(answer)
    }

    /// A section added to its settings (`section`: its line in `kuvo/settings`; `page`: its page,
    /// each row's revision worked out as it's read), for kinds its own pages don't have yet; one
    /// added again in place of the one before.
    pub fn add_section(&mut self, section: Value, page: Value) {
        self.more_sections.retain(|(listed, _)| listed["id"] != section["id"]);
        self.more_sections.push((section, page));
    }

    /// A browser setting changes, as from another client meanwhile.
    pub fn set_browser(&mut self, key: &str, value: Value) {
        self.browser[key] = value;
    }

    pub fn set_account_said(&mut self, account: &str, said: Value) {
        self.said.insert(account.to_owned(), said);
    }

    pub fn set_agent_metadata(&mut self, id: &str, metadata: Value) {
        let account = self.agents.iter_mut().find(|each| each["id"] == id).expect("sample agent");
        account["metadata"].as_object_mut().unwrap().extend(metadata.as_object().unwrap().clone());
    }

    pub fn set_config(&mut self, path: &[&str], value: Value) {
        let path: Vec<String> = path.iter().map(|part| (*part).to_owned()).collect();
        set_at(&mut self.config, &path, value);
    }

    fn usage_version(&self) -> String {
        format!("{}/mac", self.usage_version)
    }

    fn usage_answer(&self, stale: &[&str]) -> Value {
        json!({ "data": {
            "settings": { "notifications": self.usage, "autoArchiveDays": self.archive.get("autoArchiveDays").cloned().unwrap_or(Value::Null), "autoArchiveMerged": self.archive.get("autoArchiveMerged").cloned().unwrap_or(json!(false)) },
            "versions": { "notifications": self.usage_version() },
            "imported": true,
            "stale": stale,
            "notificationAvailability": [],
        } })
    }

    /// Starts a sign-in in the browser, as the box does: the attempt its engine (or bridge)
    /// answers, with the code its page asks for apart (`userCode`). The engine leaves a device
    /// sign-in's code in its page's address; the box says it.
    fn start(&mut self, agents: bool, account: &str, body: &Value) -> Value {
        let id = format!("att_{}", self.next);
        self.next += 1;
        let method_id = body["methodID"].as_str().unwrap_or_default();
        let device = method_id == "device";
        // (Claude Code's ends on a code to paste back, as a box says once its page is the one it
        // printed, unless a client elsewhere passes its own page's return back, as the boxes do;
        // Antigravity's always prints one for a client elsewhere; the others come back by
        // themselves.)
        let browser_return = body["browserReturn"] == true && self.return_port.is_some();
        let claude = agents && account.starts_with("claude-code");
        let printed = (claude && !browser_return) || (agents && account == "antigravity" && browser_return);
        let accepts_code = claude || printed;
        let instructions = if device { "Enter the code on the page." } else if claude && printed { "Sign in on Claude’s page, then paste its code here." } else if printed { "Sign in with Google on its page, then paste the code it gives you here." } else if agents { "Finish signing in with ChatGPT in your browser." } else { "" };
        let mut attempt = json!({
            "attemptID": id, "url": format!("https://sign-in.stand-in.invalid/{account}/{method_id}{}", if device { "?user_code=WDJB-MJHT" } else { "" }),
            "instructions": instructions,
            "mode": if printed { "code" } else { "auto" }, "acceptsCode": accepts_code,
            "time": { "created": 0, "expires": 900_000 },
        });
        let mut status = if account == "poe" {
            json!({ "status": "failed", "message": "access_denied", "failure": failure(Some("access_denied")) })
        } else {
            json!({ "status": "pending" })
        };
        // A client elsewhere forwards its page's return here, as the box tells it (PROTOCOL.md,
        // "Signing in"): where it comes back (`returnToBox`), and to paste it if that can't load.
        if let Some(port) = self.return_port.filter(|_| browser_return && !printed && !device) {
            let url = format!("https://sign-in.stand-in.invalid/{account}/{method_id}?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fcallback&state=stand-in-{id}");
            let back = json!({
                "url": url, "returnToBox": format!("http://127.0.0.1:{port}/callback"), "pasteAddress": true,
                "instructions": "Finish signing in in your browser. If the last page can’t load, copy its address and paste it here.",
            });
            for (key, value) in back.as_object().into_iter().flatten() {
                attempt[key] = value.clone();
                status[key] = value.clone();
            }
        }
        if device {
            attempt["userCode"] = json!("WDJB-MJHT");
            status["userCode"] = json!("WDJB-MJHT");
        }
        self.attempts.insert(id, Attempt { agents, account: account.to_owned(), status, asked: 0 });
        attempt
    }

    fn integration_answer(&mut self, method: &str, agents: bool, api: &[&str], body: &Value) -> Option<(u16, Value)> {
        let account = api.get(1).map(|part| path_part(part)).unwrap_or_default();
        let known = |this: &Self| (if agents { &this.agents } else { &this.engine }).iter().any(|each| each["id"] == account.as_str());
        // The coding agents' bridge says where it runs, and answers a step done with nothing more.
        let done = || if agents { json!({}) } else { json!({ "data": true }) };
        let answer = match (method, api) {
            ("GET", ["integration"]) if agents => (200, json!({ "data": &self.agents, "location": { "directory": super::HOME } })),
            ("GET", ["integration"]) => (200, json!({ "data": &self.engine })),
            ("POST", ["integration", _, "connect", "oauth", attempt, "complete"]) => {
                let attempt = path_part(attempt);
                if !self.attempts.contains_key(&attempt) {
                    return Some((404, json!({ "message": "That sign-in isn’t known here." })));
                }
                if body["code"].as_str().is_none_or(|code| code.trim().is_empty() || code.contains("wrong")) {
                    return Some((400, json!({ "message": "That code wasn’t taken. Paste the whole code the page gave." })));
                }
                if !self.defer_pasted_codes {
                    self.end(&attempt, Ending::Complete, None);
                }
                (200, done())
            }
            ("DELETE", ["integration", _, "connect", "oauth", attempt]) => {
                self.attempts.remove(&path_part(attempt));
                (200, done())
            }
            ("POST", ["integration", _, "connect", "key"]) if known(self) => {
                let key = body["key"].as_str().unwrap_or_default();
                if !key.starts_with("sk-") {
                    return Some((400, json!({ "message": "That key wasn’t accepted (401 Unauthorized)." })));
                }
                self.connect(agents, &account, "key", "API key");
                (200, done())
            }
            ("POST", ["integration", _, "connect", "external"]) if known(self) => {
                self.connect(agents, &account, "external", "AWS credentials");
                (200, done())
            }
            ("POST", ["integration", _, "install"]) if agents && known(self) => {
                if let Some(found) = self.agents.iter_mut().find(|each| each["id"] == account.as_str()) {
                    found["metadata"]["installed"] = json!(true);
                    found["metadata"]["version"] = json!("1.2.0");
                    // (One removed before is added back, with the accounts you added to it.)
                    if let Some(metadata) = found["metadata"].as_object_mut() {
                        metadata.remove("removed");
                    }
                }
                let prefix = format!("{account}@");
                let (back, waiting): (Vec<Value>, Vec<Value>) = std::mem::take(&mut self.waiting).into_iter().partition(|each| each["id"].as_str().is_some_and(|id| id.starts_with(&prefix)));
                self.waiting = waiting;
                self.agents.extend(back);
                (200, json!({ "data": { "installed": true, "version": "1.2.0" } }))
            }
            ("POST", ["integration", _, "disconnect"]) if agents && known(self) => {
                if let Some(found) = self.agents.iter_mut().find(|each| each["id"] == account.as_str()) {
                    found["connections"] = json!([]);
                }
                (200, done())
            }
            ("GET" | "POST" | "DELETE", ["integration", ..]) => (404, json!({ "message": "There’s no such account here." })),
            _ => return None,
        };
        Some(answer)
    }
}

/// Accounts' rows as one list, as the box makes them (`layout=rows`, the box's
/// `account_facts::rows`): OpenCode's providers signed in to right under its row, each on the
/// engine's side; its row signing in to another.
/// Those that are no agent's (GitHub for Work Queue) come apart.
fn rows_together(agents: Vec<Value>, engine: Option<Vec<Value>>) -> (Vec<Value>, Vec<Value>) {
    let readable = engine.is_some();
    let (mut accounts, mut kuvo) = (Vec::new(), Vec::new());
    for mut row in engine.unwrap_or_default() {
        row["side"] = json!("engine");
        if row["id"] == "github-work-queue" {
            kuvo.push(row);
        } else if row["state"] != "signedOut" {
            row["section"] = json!("codingAgents");
            let name = row["name"].as_str().unwrap_or_default().to_owned();
            if !name.starts_with("OpenCode") {
                row["name"] = json!(format!("OpenCode · {name}"));
            }
            accounts.push(row);
        }
    }
    // (Those removed from the computer go last, under Add a Coding Agent.)
    let (mut rows, removed): (Vec<Value>, Vec<Value>) = agents.into_iter().partition(|row| row["section"] != "addCodingAgent");
    let at = rows.iter().position(|row| row["service"] == "opencode");
    if let Some(agent) = at.map(|at| &mut rows[at]).filter(|row| readable && row["state"] != "notInstalled") {
        if accounts.is_empty() && agent["line"] == "Installed" {
            agent["line"] = json!("Not signed in");
        }
        let label = if accounts.is_empty() { "Sign In" } else { "Add Another Account" };
        if let Some(actions) = agent["actions"].as_array_mut() {
            actions.insert(0, json!({ "id": "signIn", "label": label, "sheetTitle": "Sign In to OpenCode" }));
        }
    }
    let under = at.map_or(rows.len(), |at| at + 1);
    rows.splice(under..under, accounts);
    rows.extend(removed);
    (rows, kuvo)
}

/// What an account is, and whether Accounts lists it, as the box decides (PROTOCOL.md, "Signing
/// in"): a web search service and an MCP server's sign-in aren't listed; the engine's own way to a
/// plan a coding agent brings, only while it's signed in.
fn kind_of(account: &Value, agents: bool) -> (&'static str, bool) {
    match account["id"].as_str().unwrap_or_default() {
        _ if agents => ("provider", true),
        "exa" | "firecrawl" | "parallel" | "tavily" | "tinyfish" => ("search", false),
        _ if account["metadata"]["source"] == "mcp" => ("mcp", false),
        "claude-agent" => ("agentDuplicate", account["connections"].as_array().is_some_and(|connections| !connections.is_empty())),
        _ => ("provider", true),
    }
}

/// An account's mark, by the plan limits' service ids: a coding agent's is its agent's; the
/// engine's, its maker's where it has one.
fn service_of(account: &Value, agents: bool) -> Option<&str> {
    if agents {
        return account["metadata"]["agent"].as_str();
    }
    Some(match account["id"].as_str()? {
        "anthropic" | "claude-agent" => "claude",
        "github-copilot" => "copilot",
        "openai" => "codex",
        "openrouter" => "openrouter",
        "xai" => "grok",
        _ => return None,
    })
}

/// The stand-in's computer, as its box names it in a sentence.
const COMPUTER: &str = super::NAME;

/// Whether an account's only ways in are keys, as the box offers them.
fn key_only(offered: &Value) -> bool {
    offered["methods"].as_array().is_some_and(|methods| !methods.is_empty() && methods.iter().all(|method| method["type"] == "key"))
}

/// Whether an account is reached with the computer's credentials (a key perhaps beside them) and
/// no sign-in page: one you connect, not sign in to.
fn connects(offered: &Value) -> bool {
    let methods = offered["methods"].as_array().map(Vec::as_slice).unwrap_or_default();
    methods.iter().any(|method| method["type"] == "external") && !methods.iter().any(|method| method["type"] == "oauth")
}

/// Whether an account is a plan you sign in to: one of its ways in is its sign-in page
/// (`sign-in.accounts.plan`).
pub fn is_plan(offered: &Value) -> bool {
    offered["methods"].as_array().is_some_and(|methods| methods.iter().any(|method| method["type"] == "oauth"))
}

/// How an account stands, its line, its sign-ins and what can be done with it, as the box says
/// them (`kuvo_work::queue::github::account_facts`; PROTOCOL.md, `sign-in.accounts.state`): the stand-in
/// answers what a box would for its made-up accounts, held to the same cases
/// (`Vectors/sign-in.json`, `states`). `offered`: its ways in; `ended`: its saved sign-in the box
/// saw end.
pub fn said_of(account: &Value, offered: &Value, agents: bool, ended: Option<&str>, computer: &str) -> Value {
    let text = |value: &Value| value.as_str().map(|text| text.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let id = account["id"].as_str().unwrap_or_default();
    let name = Some(text(&account["name"])).filter(|name| !name.is_empty()).unwrap_or_else(|| id.to_owned());
    let meta = &account["metadata"];
    let listed: Vec<&Value> = account["connections"].as_array().map(|all| all.iter().filter(|each| each.is_object()).collect()).unwrap_or_default();
    // Each sign-in: (its answer, who, whether it reads "Signed in as", what's wrong).
    let said: Vec<(Value, String, bool, String)> = listed
        .iter()
        .map(|each| {
            let label = text(&each["label"]);
            let kind = match each["method"].as_str() {
                Some("key") => "API key".to_owned(),
                Some("external") => format!("Credentials on {computer}"),
                _ => String::new(),
            };
            let who = if label != name && label.to_lowercase() != kind.to_lowercase() { label } else { String::new() };
            let line = if each["type"] == "env" {
                format!("From {}", Some(text(&each["name"])).filter(|name| !name.is_empty()).unwrap_or_else(|| "its environment".into()))
            } else if !kind.is_empty() {
                if who.is_empty() { kind.clone() } else { format!("{kind} · {who}") }
            } else if who.is_empty() {
                "Signed in".into()
            } else {
                who.clone()
            };
            let trouble = if each["status"]["status"] == "failed" { text(&each["status"]["message"]) } else { String::new() };
            let saved = (each["type"] == "credential").then(|| each["id"].as_str()).flatten().filter(|id| !id.is_empty());
            let is_ended = (!agents && saved.is_some() && saved == ended) || each["status"]["status"] == "needs_auth";
            let state = if is_ended { "ended" } else if !trouble.is_empty() { "problem" } else { "signedIn" };
            let mut answer = json!({ "state": state, "line": line });
            if let Some(saved) = saved {
                answer["id"] = json!(saved);
            }
            (answer, who.clone(), each["type"] != "env" && kind.is_empty() && !who.is_empty(), trouble)
        })
        .collect();
    let in_use = said.first();
    let saved_in_use = listed.iter().position(|each| each["type"] == "credential").and_then(|at| said.get(at));
    let signs_in = offered["methods"].as_array().is_some_and(|methods| !methods.is_empty());
    // Keys are entered, never signed into: a key-only account's buttons say so; one reached with
    // the computer's credentials is connected.
    let (first, again, another) = if key_only(offered) {
        ("Add Key", "Replace Key", "Add Another Key")
    } else if connects(offered) {
        ("Connect", "Reconnect", "Add Another Account")
    } else {
        ("Sign In", "Sign In Again", "Add Another Account")
    };
    let added = agents && (id.contains('@') || meta["accountID"].as_str().is_some_and(|account| !account.is_empty() && account != "default"));
    // Removed from this computer: listed apart, to add back (the box's `account_facts::state`).
    if agents && meta["removed"] == true {
        let line = match meta["program"]["path"].as_str() {
            Some(path) => format!("Removed · still installed at {path}"),
            None => format!("Removed from {computer}"),
        };
        return json!({ "state": "signedOut", "line": line, "actions": [{ "id": "install", "label": "Add" }], "connections": [] });
    }
    let installs = agents && meta["installed"] == false && meta["install"].as_str().is_some_and(|install| !install.is_empty());
    let state = if installs {
        "notInstalled"
    } else if if agents { meta["signInEnded"] == true } else { in_use.is_some_and(|first| first.0["state"] == "ended") || saved_in_use.is_some_and(|saved| saved.0["state"] == "ended") } {
        "ended"
    } else if let Some(first) = in_use {
        if first.0["state"] == "problem" { "problem" } else { "signedIn" }
    } else if agents && meta["unchecked"] == true {
        "unchecked"
    } else {
        "signedOut"
    };
    let environment: Vec<String> = offered["environment"].as_array().map(|all| all.iter().filter_map(|each| each.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let line = match (state, in_use) {
        ("notInstalled", _) => format!("Not installed on {computer}"),
        ("ended", _) => "Sign-in ended".into(),
        ("problem", Some(first)) => first.3.clone(),
        ("unchecked", _) => "Couldn’t check the sign-in just now".into(),
        ("signedIn", Some(_)) if agents && meta["unchecked"] == true => "Couldn’t check the sign-in just now".into(),
        // (The box's whole name for a coding agent's sign-in: its plan as read now, and whose.)
        // (Its short name where the box offers one: the row's title already says the agent.)
        ("signedIn", Some(_)) if agents && meta["accountShortName"].is_string() => text(&meta["accountShortName"]),
        ("signedIn", Some(_)) if agents && meta["accountName"].is_string() => text(&meta["accountName"]),
        ("signedIn", Some(first)) => {
            let line = if first.2 { format!("Signed in {} {}", if listed[0]["what"] == true { "with" } else { "as" }, first.1) } else { first.0["line"].as_str().unwrap_or_default().to_owned() };
            let line = if said.len() > 1 { format!("{line} · {} accounts", said.len()) } else { line };
            // What a coding agent says it needs while it still runs, as the box adds it.
            let needs = if agents { text(&meta["message"]) } else { String::new() };
            let needs = needs.strip_suffix('.').unwrap_or(&needs);
            if needs.is_empty() { line } else { format!("{line} · {needs}") }
        }
        _ if agents && meta["programOnly"] == true && meta["installed"] == true => Some(text(&meta["message"])).filter(|message| !message.is_empty()).unwrap_or_else(|| "Installed".into()),
        _ if agents => "Not signed in".into(),
        _ if !signs_in && !environment.is_empty() => format!("Set {} in your shell profile", environment.join(" or ")),
        _ if !signs_in => "Not signed in".into(),
        _ => Some(text(&offered["hint"])).filter(|hint| !hint.is_empty()).unwrap_or_else(|| "Not signed in".into()),
    };
    let mut actions = Vec::new();
    let sign_in = |id: &str, label: &str| {
        let mut action = json!({ "id": id, "label": label });
        if agents && meta["remoteSignIn"] != true {
            action["here"] = json!(true);
        }
        action
    };
    if agents {
        if installs {
            actions.push(json!({ "id": "install", "label": "Install" }));
        } else if signs_in {
            actions.push(if !said.is_empty() || state == "ended" { sign_in("signInAgain", again) } else { sign_in("signIn", first) });
        }
        if !added && !installs && signs_in && meta["addedAccounts"] == true {
            actions.push(sign_in("addAnother", another));
        }
        let latest = text(&meta["latestVersion"]);
        if !added && !installs && meta["outdated"] == true && meta["updates"] == true && !latest.is_empty() && meta["programUpdate"]["state"] != "updating" {
            actions.push(json!({ "id": "update", "label": format!("Update to {latest}") }));
        }
        // The agent's own sign-in signs out, signed in or ended; one you added is removed instead.
        if !added && !installs && meta["signsOut"] == true && (!said.is_empty() || state == "ended") {
            let stays = if meta["signOutStops"] == true { "A turn running on it stops; your sessions stay" } else { "Your sessions stay" };
            let message = if meta["signOutShared"] == true {
                format!("{name} is signed out on {computer}, in other apps that use the same sign-in, and its models leave the model picker. {stays}; sign in again to use it.")
            } else {
                format!("{name} is signed out in Kuvo Code on {computer}, and its models leave the model picker. {stays}; sign in again to use it. Outside Kuvo Code, {name} stays as it is.")
            };
            actions.push(json!({ "id": "signOut", "label": "Sign Out", "confirm": { "title": format!("Sign out of {name}?"), "message": message, "label": "Sign Out" } }));
        }
        // The agent taken out of Kuvo Code here, in the box's words: its program and its own
        // sign-in stay. One not installed here offers Install only.
        if !added && !installs && meta["removable"] == true {
            let installed = meta["program"]["path"].as_str().is_some_and(|path| !path.is_empty());
            let signed_in = !said.is_empty() && meta["signOutShared"] == true;
            let stays = match (installed, signed_in) {
                (true, true) => format!(" {name} itself stays installed and signed in, for use outside Kuvo Code."),
                (true, false) => format!(" {name} itself stays installed, for use outside Kuvo Code."),
                (false, true) => format!(" {name} stays signed in outside Kuvo Code."),
                (false, false) => String::new(),
            };
            let message = format!("{name} leaves Accounts and the model picker on {computer}; your sessions stay, to read.{stays}");
            actions.push(json!({ "id": "remove", "label": "Remove", "confirm": { "title": format!("Remove {name} from Kuvo Code on {computer}?"), "message": message, "label": "Remove" } }));
        }
        if added {
            actions.push(json!({ "id": "rename", "label": "Rename" }));
            actions.push(json!({ "id": "remove", "label": "Remove Account", "confirm": { "title": format!("Remove {name}?"), "message": format!("This account is signed out and forgotten on {computer}: it leaves Accounts, and its models leave the model picker. A turn running on it stops; its sessions stay. Your other accounts stay signed in."), "label": "Remove Account" } }));
        }
    } else if said.is_empty() {
        if signs_in {
            actions.push(json!({ "id": "signIn", "label": first }));
        }
    } else {
        if signs_in {
            actions.push(json!({ "id": "signInAgain", "label": again }));
            actions.push(json!({ "id": "addAnother", "label": another }));
        }
        if meta["source"] != "mcp" && listed.iter().any(|each| each["type"] == "credential") {
            let stays: Vec<String> = listed.iter().filter(|each| each["type"] == "env").map(|each| text(&each["name"])).filter(|name| !name.is_empty()).collect();
            let message = if stays.is_empty() {
                format!("Its sign-ins and keys go from {computer}, and its models leave the model picker there. Sessions on its models stop until you sign in again.")
            } else {
                format!("Its saved sign-ins and keys go from {computer}. It stays signed in from {} in its shell’s environment, so its models stay.", stays.join(" and "))
            };
            actions.push(json!({ "id": "disconnect", "label": "Disconnect", "confirm": { "title": format!("Disconnect {name}?"), "message": message, "label": "Disconnect" } }));
        }
    }
    for action in &mut actions {
        if matches!(action["id"].as_str(), Some("signIn" | "signInAgain" | "addAnother")) {
            action["sheetTitle"] = json!(if key_only(offered) || connects(offered) { format!("{} · {name}", action["label"].as_str().unwrap_or_default()) } else { format!("Sign In to {name}") });
        }
    }
    let mut answer = json!({ "state": state, "line": line, "actions": actions, "connections": said.into_iter().map(|each| each.0).collect::<Vec<_>>() });
    if added {
        answer["added"] = json!(true);
    }
    answer
}

/// What the box says of a failed sign-in, as `Vectors/sign-in.json` words the cases used here.
fn failure(message: Option<&str>) -> String {
    match message {
        Some(message) if message.contains("access_denied") => "The sign-in was turned down on its page. Try again to sign in.".into(),
        Some(message) if !message.trim().is_empty() => message.to_owned(),
        _ => "Signing in didn’t work.".into(),
    }
}

/// Sets `value` at `path`, making the levels that aren't there; `null` removes it.
fn set_at(document: &mut Value, path: &[String], value: Value) {
    let Some((last, parents)) = path.split_last() else { return };
    let mut at = document;
    for key in parents {
        if !at.get(key).is_some_and(Value::is_object) {
            at[key.as_str()] = Value::Object(Map::new());
        }
        at = &mut at[key.as_str()];
    }
    if value.is_null() {
        if let Some(object) = at.as_object_mut() {
            object.remove(last);
        }
    } else {
        at[last.as_str()] = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stand-in says of an account what a box would: every case the box is held to.
    #[test]
    fn the_stand_in_says_an_accounts_state_as_the_box_does() {
        let vectors: Value = serde_json::from_str(include_str!("../../../../protocol/vectors/sign-in.json")).unwrap();
        let cases = vectors["states"].as_array().unwrap();
        assert!(cases.len() >= 41, "every case the box has: one added there is one to hold this to");
        for case in cases {
            let said = said_of(&case["account"], &case["offered"], case["agents"] == true, case["ended"].as_str(), case["computer"].as_str().unwrap());
            for key in ["state", "line", "actions", "connections", "added"] {
                assert_eq!(said[key], case[key], "{}: {key}", case["about"]);
            }
            assert_eq!(json!(is_plan(&case["offered"])), case["plan"], "{}: plan", case["about"]);
        }
    }
}

/// The caps a box holds turns at, as its usage settings keep them (`pauseCaps`), and what it says
/// of one conversation's (`conversationCaps`), as the box words them (`kuvo_services::usage::caps`).
#[derive(Debug, Clone)]
pub struct Caps {
    /// Settings' default for each window (none: off).
    pub default: (Option<u8>, Option<u8>),
    /// Each conversation's own, by its id (none: it follows; 0: off).
    pub conversations: BTreeMap<String, (Option<u8>, Option<u8>)>,
    pub version: u32,
    /// Why they can't be changed from here, where they can't.
    pub why_not: Option<String>,
    /// How much of each window is used (none: no current reading).
    pub used: (Option<f64>, Option<f64>),
    /// The account's own cap on the week, for every conversation on it.
    pub account: Option<u8>,
    /// It can't read them now, in these words.
    pub fails: Option<String>,
    /// COMPAT(2027-03-12): it plays a box from before caps were typed, whose rows are lists to pick from.
    /// Goes when no box that old is supported.
    pub older: bool,
}

impl Caps {
    pub fn new(default: (Option<u8>, Option<u8>)) -> Self {
        Caps { default, conversations: BTreeMap::new(), version: 1, why_not: None, used: (Some(0.22), Some(0.64)), account: None, fails: None, older: false }
    }

    fn answer(&self, conversation: &str) -> Value {
        if self.older {
            let row = |window: &str, title: &str| json!({ "id": format!("cap-conversation-{window}"), "title": title, "kind": "choice", "value": "80", "options": [{ "id": "80", "title": "80%" }], "can": true });
            return json!({ "data": { "versions": { "pauseCaps": self.version }, "conversationCaps": { "id": conversation, "rows": [row("session", "5-hour limit"), row("weekly", "Weekly limit")], "can": true, "based": self.version } } });
        }
        let own = self.conversations.get(conversation).copied().unwrap_or_default();
        let unit = json!({ "name": "%", "factor": 1, "decimals": 0, "rounding": "nearest" });
        let can = self.why_not.as_ref().map_or(json!(true), |why| json!({ "why": why }));
        let rows: Vec<Value> = [("session", "5-hour limit", "5 hours", own.0, self.default.0, self.used.0, None), ("weekly", "Weekly limit", "Week", own.1, self.default.1, self.used.1, self.account)].into_iter().map(|(window, title, short, cap, default, used, account)| {
            let value = match cap { Some(0) => "Off".to_owned(), Some(p) => p.to_string(), None => String::new() };
            let placeholder = match default.filter(|p| *p > 0) { Some(p) => format!("{p}%"), None => "Off".to_owned() };
            let mut row = json!({ "id": format!("cap-conversation-{window}"), "window": window, "title": title, "short": short, "kind": "text", "unit": unit, "value": value, "placeholder": placeholder, "can": can, "based": self.version });
            let from = if cap.is_none() { "default" } else if conversation.starts_with("bot_") { "bot" } else { "own" };
            let mut force = cap.or(default).filter(|p| *p > 0).map(|p| (p, from));
            if let Some(account) = account.filter(|account| force.is_none_or(|(p, _)| *account < p)) {
                force = Some((account, "account"));
                row["stricter"] = json!(format!("Claude Code · Max pauses every conversation at {account}% of the week."));
            }
            if let Some((percent, from)) = force {
                row["cap"] = json!({ "percent": percent, "from": from });
            }
            match used {
                Some(used) => row["meter"] = json!({ "used": used, "near": force.is_some_and(|(p, _)| used * 100. >= f64::from(p) - 10.) }),
                None => row["unread"] = json!("No current reading"),
            }
            row
        }).collect();
        let mine = own.0.is_some() || own.1.is_some();
        let whose = mine.then(|| if conversation.starts_with("bot_") { "This bot’s own" } else { "This session’s own" });
        json!({ "data": { "versions": { "pauseCaps": self.version }, "conversationCaps": {
            "id": conversation, "rows": rows, "can": can, "based": self.version, "own": whose, "follow": whose.map(|_| "Follow Settings"),
        } } })
    }

    fn change(&mut self, conversation: &str, body: &Value) -> Result<(), (u16, &'static str)> {
        if self.why_not.is_some() {
            return Err((403, "Change your setup’s usage settings on its main computer."));
        }
        if body["based"] != json!(self.version) {
            return Err((409, "Usage caps changed. Read them again."));
        }
        let own = self.conversations.entry(conversation.to_owned()).or_default();
        if body["follow"] == json!(true) {
            *own = (None, None);
        } else {
            let typed = body["value"].as_str().ok_or((400, REFUSED))?.trim();
            let typed = typed.strip_suffix('%').unwrap_or(typed).trim();
            let value = if typed.is_empty() { None } else if typed.eq_ignore_ascii_case("off") { Some(0) } else { Some(typed.parse::<u8>().ok().filter(|p| *p <= 100).ok_or((400, REFUSED))?) };
            match body["window"].as_str() {
                Some("session") => own.0 = value,
                Some("weekly") => own.1 = value,
                _ => return Err((400, "Choose the window to cap.")),
            }
        }
        if *own == (None, None) {
            self.conversations.remove(conversation);
        }
        self.version += 1;
        Ok(())
    }

    /// One conversation's own, as kept now.
    pub fn own(&self, conversation: &str) -> (Option<u8>, Option<u8>) {
        self.conversations.get(conversation).copied().unwrap_or_default()
    }
}

const REFUSED: &str = "Enter a whole percentage from 0 to 100, such as 65.";
