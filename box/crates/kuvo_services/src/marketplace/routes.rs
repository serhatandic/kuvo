//! All 27 `kuvo/marketplace*` routes, shared mutations, skill preview cache, and peer forwarding.

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::StatusCode;
use kuvo_protocol::routes::*;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde_json::{Value, json};

use crate::{
    config::{ConfigPaths, SettingsChanged, SettingsRead},
    skills::{
        library::{SkillLibrary, pasted_source},
        look::plain_title,
        names::{decode_uri_component, is_item_id, is_skill_folder, skill_about, skill_name},
        store::{MARKETPLACE_SKILL, SkillFailure, SkillFile, SkillStore, is_repo_id, local_skill, now_secs, sha256_hex},
    },
};

use super::{
    bots::{
        AgentBotRef, AgentBots, AgentSetup, MARKETPLACE_SCOPE, MarketplaceScope, bot_options, bots_dir_for,
        local_agent_bots, marketplace_scope, missing_apps, offered_includes, project_bot_scope,
        seed_routines, valid_request_id,
    },
    catalog::{CatalogAgent, CatalogCheck, CatalogSkill, CatalogStore, DOWNLOAD_FAILED, NOT_REFRESHED, as_shown, is_endpoint},
    connections::{ConnectionError, Connections},
    installations::{
        Installations, InstallationsStore, InstalledApp, InstalledSkill, RemovedManaged, RemovedSkill,
        SaveOutcome, removal_for, skill_revision, valid_installed_app, valid_installed_skill,
    },
    skill_sources::{BuiltinOffer, BuiltinSkill, FolderSkill, archived_skill, engine_skill_offers, stored_skills, importable_skill, owned_skill_path, plain_store_root},
};

#[path = "skill_files.rs"]
mod skill_files;
#[path = "checklist.rs"]
mod checklist;
#[path = "keys.rs"]
pub(super) mod keys;
#[path = "custom.rs"]
pub(super) mod custom;
#[path = "switch.rs"]
pub(super) mod switch;
#[path = "fleet.rs"]
pub(super) mod fleet;
#[path = "duplicates.rs"]
pub(super) mod duplicates;
#[cfg(test)]
#[path = "fleet_tests.rs"]
mod fleet_tests;

#[path = "own_skills.rs"]
mod own_skills;
#[path = "skill_chat.rs"]
mod skill_chat;
#[path = "skill_proposals.rs"]
pub mod skill_proposals;
#[path = "skill_tools.rs"]
pub mod skill_tools;
#[path = "service_tools.rs"]
pub mod service_tools;
#[path = "skill_import.rs"]
mod skill_import;
#[path = "look.rs"]
mod look;
#[path = "about.rs"]
mod about;
#[path = "page.rs"]
mod page;
#[path = "collections.rs"]
mod collections;
#[path = "list_state.rs"]
pub(super) mod list_state;

const ROOT: &str = "kuvo/marketplace";
const YOUR_SKILLS: &str = "Your skills";
const MISSING: &str = "There’s no Marketplace item here.";
/// An entry that isn’t what was shown when it was asked for.
const APP_CHANGED: &str = "This integration changed. Look at it again before adding it.";
const BOT_CHANGED: &str = "This bot changed. Open its details and review the new version.";

#[derive(Debug, Clone)]
pub struct MarketplaceComputer {
    pub key: String,
    pub name: String,
    pub here: bool,
    pub available: bool,
    pub present: bool,
    /// Direct changes can wake it. Reads still require ordinary availability.
    pub standby: bool,
    pub supports_skill_removal: bool,
    pub supports_integrations: bool,
    pub supports_vault_key: bool,
    pub supports_fleet: bool,
    pub supports_remote_sign_in: bool,
    pub supports_app_snapshot: bool,
    /// It takes an integration's token from another computer over the vault lane (#5571).
    pub supports_token_copy: bool,
    /// A service is turned off and on for it from another computer, and it says what's off there.
    pub supports_switch: bool,
}

#[derive(Debug, Clone)]
pub struct PeerAct {
    pub method: String,
    pub item: String,
    pub body: Value,
}

pub type PeerActFuture<'a> = Pin<Box<dyn Future<Output = (u16, Value)> + Send + 'a>>;
pub type PeerChangeFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// What's known of the computers as it changes, for one loop: each has its own, and sees every
/// change. (Shared, a lost connection told to one loop was never told to the other, and the list
/// stayed confirmed.)
pub trait PeerChanges: Send {
    /// Waits until what's known of the computers changed: one went away or came back.
    fn changed(&mut self) -> PeerChangeFuture<'_>;
}

struct NoChanges;

impl PeerChanges for NoChanges {
    fn changed(&mut self) -> PeerChangeFuture<'_> { Box::pin(std::future::pending()) }
}

pub trait MarketplacePeers: Send + Sync {
    fn computers(&self, here_name: &str) -> Vec<MarketplaceComputer>;
    fn peer_bots(&self) -> HashMap<String, Vec<AgentBotRef>>;
    fn changes(&self) -> Box<dyn PeerChanges> { Box::new(NoChanges) }
    fn forward<'a>(&'a self, peer_key: &'a str, act: PeerAct) -> PeerActFuture<'a>;
    /// Hands integration `app`'s token (its credential `name`) to computer `peer_key`, sealed to
    /// it over the vault's encrypted copy lane; that computer's answer once it has kept it.
    fn send_token<'a>(&'a self, _peer_key: &'a str, _app: &'a str, _name: &'a str, _token: &'a str) -> PeerActFuture<'a> {
        Box::pin(async { no(501, "This computer can’t send a token to your other computers.") })
    }
}

pub struct StandalonePeers;

impl MarketplacePeers for StandalonePeers {
    fn computers(&self, here_name: &str) -> Vec<MarketplaceComputer> {
        vec![MarketplaceComputer { key: "here".into(), name: here_name.into(), here: true, available: true, present: true, standby: false, supports_skill_removal: true, supports_integrations: true, supports_vault_key: true, supports_fleet: true, supports_remote_sign_in: true, supports_app_snapshot: true, supports_token_copy: true, supports_switch: true }]
    }
    fn peer_bots(&self) -> HashMap<String, Vec<AgentBotRef>> { HashMap::new() }
    fn forward<'a>(&'a self, _: &'a str, _: PeerAct) -> PeerActFuture<'a> {
        Box::pin(async { no(503, "Marketplace changes are waiting for the main computer.") })
    }
}

struct PreviewEntry { skill: InstalledSkill, expires: Instant }
/// A newer version of a skill, as the daily check or the catalog found it.
#[derive(Clone)]
struct AvailableUpdate { version: String, skill: InstalledSkill }
/// One notice for the new skill updates a daily check found, with the skills they belong to.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillUpdatesNotice { pub title: String, pub body: String, pub names: Vec<String> }
/// Tells the box's notice history about new skill updates; true once it kept the notice.
pub type SkillUpdatesTeller = Arc<dyn Fn(SkillUpdatesNotice) -> bool + Send + Sync>;
struct SkillsHere { can_switch: bool, denied: HashSet<String>, deleted: Vec<Value>, places: Vec<String> }

impl SkillsHere {
    /// Whether agents here use an installed skill, and why that can't be changed if it can't.
    fn switch(&self, skill: &mut Value) {
        skill["enabled"] = Value::Bool(!self.denied.contains(str_at(skill, "id")));
        if !self.can_switch && skill.get("switchWhy").is_none() { skill["switchWhy"] = json!("Permissions are set as something other than a list. Change them in the settings file."); }
    }
}

pub struct MarketplaceService {
    pub home: PathBuf,
    pub account_home: PathBuf,
    pub is_mac: bool,
    pub computer_name: String,
    pub bots_dir: PathBuf,
    pub catalog: Arc<CatalogStore>,
    pub installations: Arc<InstallationsStore>,
    pub connections: Arc<Connections>,
    pub skills: Arc<SkillStore>,
    pub skill_library: Arc<SkillLibrary>,
    pub config: ConfigPaths,
    pub peers: Arc<dyn MarketplacePeers>,
    uploads: Mutex<HashMap<String, Vec<u8>>>,
    previews: Mutex<HashMap<String, PreviewEntry>>,
    /// Newer versions found by the once-a-day check of skills from GitHub, by skill name.
    skill_updates: Mutex<HashMap<String, AvailableUpdate>>,
    /// The newest commit looked at that left a skill as it is, by skill name, and the skill it was
    /// looked at for: its files aren't fetched again for that one.
    same_at: Mutex<HashMap<String, (String, String)>>,
    /// Where the daily check tells about new skill updates, once the box is wired.
    skill_updates_teller: std::sync::OnceLock<SkillUpdatesTeller>,
    fleet_flows: fleet::FleetFlows,
    last_said: switch::LastSaid,
    turns: switch::Turns,
    /// This computer's bots, for Add Agent: given once its box has them.
    agent_bots: std::sync::OnceLock<Arc<dyn AgentBots>>,
    /// The open proposals, read again as the skills they're about change.
    pub(super) proposals: std::sync::OnceLock<crate::proposals::Proposals>,
    pub(super) tool_relay: std::sync::OnceLock<kuvo_agents::tool_relay::ToolRelay>,
    /// Whether this computer's copy of the list is known to be the main computer's.
    pub(super) list: list_state::ListCheck,
    /// What's looked at again once GitHub takes requests.
    pub(super) waits: super::waits::Waits,
}

/// How long the page waits for another computer's part of it (its sign-ins, its own servers).
pub(super) const PAGE_WAIT: Duration = Duration::from_secs(2);

impl MarketplaceService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        home: &Path, account_home: &Path, is_mac: bool, computer_name: String,
        catalog: Arc<CatalogStore>, installations: Arc<InstallationsStore>,
        connections: Arc<Connections>, skills: Arc<SkillStore>,
        skill_library: Arc<SkillLibrary>, config: ConfigPaths, peers: Arc<dyn MarketplacePeers>,
    ) -> Self {
        Self {
            home: home.to_owned(), account_home: account_home.to_owned(), is_mac, computer_name,
            bots_dir: bots_dir_for(home), catalog, installations, connections, skills, skill_library,
            config, peers, uploads: Default::default(), previews: Mutex::new(HashMap::new()), skill_updates: Mutex::new(HashMap::new()), same_at: Default::default(), skill_updates_teller: std::sync::OnceLock::new(), fleet_flows: Default::default(), last_said: Default::default(), turns: Default::default(), agent_bots: std::sync::OnceLock::new(), proposals: std::sync::OnceLock::new(), tool_relay: std::sync::OnceLock::new(),
            list: Default::default(), waits: super::waits::Waits::new(home),
        }
    }

    /// Where the daily skill check tells about updates it hasn't told before.
    pub fn give_skill_updates_teller(&self, tell: SkillUpdatesTeller) {
        let _ = self.skill_updates_teller.set(tell);
    }

    /// Native coding agents' command processes, in addition to the OpenCode server statuses.
    pub fn give_tool_relay(&self, relay: kuvo_agents::tool_relay::ToolRelay) {
        let _ = self.tool_relay.set(relay);
    }

    /// Skills are proposed through `proposals` from here on.
    pub fn give_proposals(self: &Arc<Self>, proposals: &crate::proposals::Proposals) {
        proposals.register(skill_proposals::KIND, Arc::new(skill_proposals::SkillProposals(self.clone())));
        proposals.register(service_tools::KIND, Arc::new(service_tools::ServiceProposals(self.clone())));
        let _ = self.proposals.set(proposals.clone());
    }

    /// This computer's bots, for Add Agent.
    pub fn give_agent_bots(&self, bots: Arc<dyn AgentBots>) {
        let _ = self.agent_bots.set(bots);
    }

    async fn agent_options(&self, agent: &CatalogAgent) -> Value {
        let missing = missing_apps(agent, &self.catalog, &self.installations, &self.connections, self.list_state().confirmed()).await;
        bot_options(agent, self.agent_bots.get().map(AsRef::as_ref), missing).await
    }

    pub async fn reconcile(&self, state: Option<&Installations>, _discovered: &[PathBuf]) -> Vec<String> {
        let owned;
        let state = match state {
            Some(s) => s,
            None => match self.installations.read() { Ok(s) => { owned = s; &owned } Err(e) => return vec![e] },
        };
        let mut p = self.installations.project_skills(Some(&self.bots_dir));
        p.extend(self.connections.project_apps(Some(&state.apps)).await);
        p
    }

    /// The main holds the installation list. A member may not have received its latest
    /// signed replication yet (especially after a forwarded removal). A change waits for it.
    async fn refresh_installations(&self) -> Result<(), (u16, Value)> {
        self.require_setup_view()?;
        self.ask_main(Duration::from_secs(3)).await
    }

    /// Right after a start the setup may not be read yet: wait for it briefly.
    async fn wait_for_setup(&self) {
        let Some(mut setup) = self.installations.setup_handle() else { return };
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while setup.marketplace_setup().is_none() {
                if !setup.changed().await { return; }
            }
        }).await;
    }

    fn require_setup_view(&self) -> Result<(), (u16, Value)> {
        if self.installations.has_setup_handle() && self.installations.setup_state().is_none() {
            return Err(no(503, "Marketplace is waiting for your setup to reconnect."));
        }
        Ok(())
    }

    fn read_state(&self) -> Result<Installations, (u16, Value)> {
        self.require_setup_view()?;
        self.installations.read().map_err(|e| no(502, &e))
    }

    /// The list as a page read shows it, and whether it's confirmed. The check with the main is
    /// waited for first: its answer may bring a newer list, and a list said to be confirmed is
    /// never the one from before that answer.
    async fn settled_list(&self) -> Result<(Installations, list_state::ListState), (u16, Value)> {
        // (Before the setup is read there's no list to confirm.)
        self.require_setup_view()?;
        let list = self.settled_list_state().await;
        Ok((self.read_state()?, list))
    }

    /// The help tool reads only the locally known installation list and connection
    /// states. It does not refresh, project credentials, or forward a desktop route.
    pub(crate) async fn help_apps(&self) -> Option<Vec<Value>> {
        let state = self.read_state().ok()?;
        let mut apps = Vec::with_capacity(state.apps.len());
        for app in &state.apps {
            apps.push(json!({ "name": app.title, "connection": self.connections.connection_state(app).await }));
        }
        Some(apps)
    }

    fn files_on_this_box(&self, id: &str) -> bool {
        let folder = self.skills.skills_dir.join(id);
        std::fs::symlink_metadata(&folder).is_ok() && (!owned_skill_path(&self.home, &self.skills.skills_dir, &folder) || !folder.join(MARKETPLACE_SKILL).exists())
    }

    fn offer_skill(item: &CatalogSkill) -> InstalledSkill {
        InstalledSkill { name: item.id.clone(), files: item.files.clone(), source: None, origin: "catalog".into(), version: Some(item.version.clone()) }
    }

    /// Whether this computer owns the shared skill library: the main computer of a setup, or a
    /// computer with no setup. Members receive the list from their main and don't check it.
    pub(super) fn owns_skill_library(&self) -> bool {
        match self.installations.setup_state() {
            Some(setup) => setup.main_here,
            None => !self.installations.has_setup_handle(),
        }
    }

    /// What the daily check leaves in a small file of its own under `run/`: `{"checked": <unix s>,
    /// "told": {<skill>: <version>}}`.
    fn skill_check_file(&self) -> PathBuf { self.home.join("run/skill-updates.json") }

    fn read_skill_check(&self) -> Option<Value> {
        let bytes = kuvo_store::files::read(&self.skill_check_file()).ok()??;
        serde_json::from_slice(&bytes).ok()
    }

    pub(super) fn last_skill_check(&self) -> Option<i64> {
        self.read_skill_check()?.get("checked")?.as_i64().filter(|at| *at > 0)
    }

    /// The versions already told the bell about, by skill name.
    fn told_skill_updates(&self) -> HashMap<String, String> {
        self.read_skill_check()
            .and_then(|value| value.get("told").cloned())
            .and_then(|told| serde_json::from_value(told).ok())
            .unwrap_or_default()
    }

    fn write_skill_check(&self, at: i64, told: &HashMap<String, String>) {
        let run = self.home.join("run");
        let _ = kuvo_store::files::create_private_dirs(&run);
        let bytes = serde_json::to_vec(&json!({ "checked": at, "told": told })).unwrap_or_default();
        let _ = kuvo_store::files::write_atomic(&self.skill_check_file(), &bytes);
    }

    #[cfg(test)]
    pub(super) fn record_skill_check(&self, at: i64) {
        self.write_skill_check(at, &self.told_skill_updates());
    }

    /// A computer that stopped owning the list must not show what its checks found.
    pub(super) fn forget_skill_updates(&self) {
        if let Ok(mut updates) = self.skill_updates.lock() { updates.clear(); }
    }

    /// The newer version of a GitHub skill found by the daily check, while it's still newer
    /// than what's installed and this computer owns the list.
    fn source_update(&self, skill: &InstalledSkill) -> Option<AvailableUpdate> {
        if !self.owns_skill_library() {
            self.forget_skill_updates();
            return None;
        }
        let update = self.skill_updates.lock().ok()?.get(&skill.name).cloned()?;
        (skill_revision(&update.skill) != skill_revision(skill)).then_some(update)
    }

    /// Whether an installed skill is the catalog's of that name: added from it, or one that says
    /// the same. Any other is the person's own, and the catalog's never takes its place.
    fn is_listed(skill: &InstalledSkill, listed: &CatalogSkill) -> bool {
        skill.origin == "catalog" || skill.source.is_none() && says_the_same(&skill.files, &listed.files)
    }

    /// The catalog's current offer, where it says something else than what was added from it.
    fn catalog_update(skill: &InstalledSkill, listed: &CatalogSkill) -> Option<AvailableUpdate> {
        (skill.origin == "catalog" && !says_the_same(&skill.files, &listed.files))
            .then(|| AvailableUpdate { version: listed.version.clone(), skill: Self::offer_skill(listed) })
    }

    /// The newer version known for an installed skill.
    fn skill_update(&self, skill: &InstalledSkill, listed: Option<&CatalogSkill>) -> Option<AvailableUpdate> {
        if skill.source.is_some() {
            self.source_update(skill)
        } else {
            listed.and_then(|listed| Self::catalog_update(skill, listed))
        }
    }

    /// `available` as the skill's details carry it: the newer version and its files, what it
    /// changes, and for a GitHub skill its staged preview so the update installs those exact bytes.
    fn available_card(&self, skill: &InstalledSkill, update: &AvailableUpdate) -> Value {
        let mut available = json!({
            "version": update.version,
            "revision": skill_revision(&update.skill),
            "files": &update.skill.files,
        });
        let changes = skill_changes(&skill.files, &update.skill.files);
        if !changes.is_empty() {
            available["changes"] = json!(changes);
        }
        if skill.source.is_some() {
            let (_, preview) = self.stage_preview(update.skill.clone());
            if let Some(id) = preview.get("preview").cloned() {
                available["preview"] = id;
            }
        }
        available
    }

    /// The once-a-day check of installed skills. GitHub skills compare their source's commit
    /// SHA first and download files only when it changed, with the same check "Check for
    /// Update" uses; catalog skills come from the catalog refresh and are compared when read.
    /// A failed fetch leaves what was known before. Only the computer that owns the shared
    /// list checks, so a setup's members don't fetch too.
    pub async fn check_skill_updates(&self) -> bool {
        self.wait_for_setup().await;
        if !self.owns_skill_library() {
            self.forget_skill_updates();
            return false;
        }
        let state = match self.read_state() { Ok(state) => state, Err(_) => return false };
        let previous = self.skill_updates.lock().map(|updates| updates.clone()).unwrap_or_default();
        let mut next = HashMap::new();
        for skill in &state.skills {
            let Some(src) = &skill.source else { continue };
            let given = github_source_body(src, None);
            let remember = |next: &mut HashMap<String, AvailableUpdate>| {
                if let Some(known) = previous.get(&skill.name) {
                    next.insert(skill.name.clone(), known.clone());
                }
            };
            let commit = match self.skill_library.github_commit(&given).await {
                Ok(commit) => commit,
                Err(_) => { remember(&mut next); continue; }
            };
            let looked = (skill_revision(skill), commit.clone());
            if commit == src.commit || self.same_at.lock().is_ok_and(|same| same.get(&skill.name) == Some(&looked)) { continue; }
            // (It may be here under a name of its own.)
            match self.skill_library.github_skill(&given, false).await.and_then(|p| look::renamed(p, Some(&skill.name))) {
                Ok(offered) => {
                    if skill_revision(&offered) != skill_revision(skill) {
                        let version = offered.source.as_ref().map(|source| source.commit.clone()).unwrap_or_default();
                        next.insert(skill.name.clone(), AvailableUpdate { version, skill: offered });
                    } else if let Ok(mut same) = self.same_at.lock() {
                        same.insert(skill.name.clone(), looked);
                    }
                }
                Err(_) => remember(&mut next),
            }
        }
        if !self.owns_skill_library() {
            self.forget_skill_updates();
            return false;
        }
        let told_before = self.told_skill_updates();
        let mut new_names = Vec::new();
        for skill in &state.skills {
            let Some(update) = next.get(&skill.name) else { continue };
            if told_before.get(&skill.name) != Some(&update.version) {
                new_names.push(skill.name.clone());
            }
        }
        if let Ok(mut updates) = self.skill_updates.lock() {
            *updates = next.clone();
        }
        // (A notice never held back the updates shown in Marketplace; one that couldn't be told
        // is tried again by the next check.)
        let told = new_names.is_empty()
            || self.skill_updates_teller.get().is_some_and(|tell| tell(skill_updates_notice(&new_names)));
        let mut told_now = HashMap::new();
        for (name, update) in &next {
            if (told && new_names.contains(name)) || told_before.get(name) == Some(&update.version) {
                told_now.insert(name.clone(), update.version.clone());
            }
        }
        self.write_skill_check(kuvo_store::now_secs(), &told_now);
        true
    }

    fn catalog_app(&self, id: &str) -> Option<InstalledApp> { self.listed_app(id).map(|(app, _)| app) }

    /// One the list offers, and the digest naming it as it is there.
    fn listed_app(&self, id: &str) -> Option<(InstalledApp, String)> {
        self.catalog.offered_apps().into_iter().find(|a| a.id == id).map(|e| (InstalledApp {
            id: e.id, title: e.title, category: e.category, summary: e.summary, url: e.url, auth: e.auth, origin: "catalog".into(), logo: None, headers: Default::default(), codemode: None, vault_header: None, installation: None,
        }, e.digest))
    }

    /// The bot of `id` this computer's list offers. Where another computer was shown a different
    /// one, the list is checked once first: this one may be behind.
    async fn agent_asked_for(&self, id: &str, body: &Value) -> Option<CatalogAgent> {
        let find = || self.catalog.offered_agents().into_iter().find(|a| a.id == id);
        let found = find();
        if found.as_ref().is_some_and(|agent| as_shown(body, &agent.digest)) || body.get("digest").is_none() { return found; }
        let _ = self.catalog.refresh().await;
        find()
    }

    /// Why this bot can't be added here: a skill it comes with is already here by that name, with
    /// other files than the ones shown with the bot.
    fn another_skill(&self, agent: &CatalogAgent, state: &Installations) -> Option<(u16, Value)> {
        let cat = self.catalog.catalog();
        let other = cat.skills.iter().filter(|listed| agent.skills.contains(&listed.id)).find(|listed| {
            state.skills.iter().find(|own| own.name == listed.id)
                .is_some_and(|own| own.files.len() != listed.files.len() || !listed.files.iter().all(|file| own.files.contains(file)))
        })?;
        Some(no(409, &format!("Your skill “{}” isn’t the one this bot comes with. Update or remove it in Marketplace, then add the bot.", other.title)))
    }

    /// Where an integration's picture is read, where it has one.
    pub(super) fn logo_route(&self, app: &InstalledApp) -> Option<String> {
        (app.logo.is_some() || (app.origin == "catalog" && self.catalog.offered_apps().iter().any(|a| a.id == app.id)))
            .then(|| format!("{ROOT}/apps/{}/logo", app.id))
    }

    /// `listed`: the digest of the list's entry `app` was read from, where it isn't added.
    async fn app_card(&self, app: &InstalledApp, installed: bool, details: bool, listed: Option<&str>) -> Value {
        let conn = if installed { Some(self.connections.connection_state(app).await) } else { None };
        let logo = self.logo_route(app);
        let status = match (installed, conn) {
            (true, _) if self.installations.removed_here(app) => Some(json!({"words":"Removed from this computer","tone":"quiet"})),
            (true, Some("off")) => Some(json!({ "words": "Off", "tone": "quiet" })),
            (true, Some("ready")) => Some(json!({ "words": if app.auth == "open" { "Added" } else { "Connected" }, "tone": "good" })),
            (true, Some("unavailable")) if app.vault_header.is_some() => Some(json!({"words":"Waiting for the key","tone":"quiet"})),
            (true, Some("locked")) => Some(json!({ "words": "Vault locked", "tone": "warning" })),
            (true, Some("sign-in")) => Some(json!({ "words": "Needs sign-in", "tone": "warning" })),
            _ => None,
        };
        let actions = if installed {
            let mut list = Vec::new();
            if app.auth != "open" && app.vault_header.is_none() && conn != Some("off") {
                list.push(json!({ "id": "connect", "title": if conn == Some("ready") { "Reconnect" } else { "Sign In" }, "enabled": conn != Some("locked") }));
                if conn == Some("ready") { list.push(json!({ "id": "disconnect", "title": "Disconnect on This Computer" })); }
            }
            let removed = if app.vault_header.is_some() {
                "Agents can’t reach it any more, on any computer."
            } else {
                "Agents can’t reach it any more, on any computer. The sign-in is deleted."
            };
            list.push(json!({
                "id": "remove", "title": "Remove from All Computers", "style": "destructive",
                "confirm": { "title": format!("Remove {}?", app.title), "body": removed, "button": "Remove" }
            }));
            list
        } else {
            vec![json!({ "id": "add", "title": if app.auth == "open" { "Add" } else { "Connect" } })]
        };
        let mut out = json!({
            "id": app.id, "title": app.title, "name": app.title, "category": if app.origin == "custom" { "" } else { &app.category }, "summary": app.summary,
            "kind": "web", "origin": app.origin, "installed": installed, "added": installed, "actions": actions,
        });
        let m = out.as_object_mut().unwrap();
        if let Some(digest) = listed.filter(|_| !installed) { m.insert("digest".into(), json!(digest)); }
        if app.origin == "custom" && let Some(address) = super::integrations::display_address(&app.url) {
            m.insert("address".into(), json!(address));
            if let Ok(url) = url::Url::parse(&app.url) {
                if let Some(host) = url.host_str() { m.insert("host".into(), json!(host)); }
            }
        }
        if installed {
            let mut checklist_actions = vec![json!({"id":"remove","title":"Remove…","style":"destructive",
                "scopes":[{"id":"here","title":"This computer only"},{"id":"all","title":"All computers"}],"defaultScope":"here"})];
            if app.origin == "custom" { checklist_actions.push(json!({"id":"rename","title":"Rename"})); }
            if app.auth == "open" && self.installations.removed_here(app) {
                checklist_actions.push(json!({"id":"add","title":"Add on This Computer"}));
            }
            checklist_actions.extend(self.switch_from_menu(conn));
            m.insert("checklistActions".into(), json!(checklist_actions));
        }
        if let Some(l) = logo { m.insert("logo".into(), json!(l)); }
        if let Some(c) = conn { m.insert("connection".into(), json!(c)); }
        if let Some(s) = status { m.insert("status".into(), s); }
        if details {
            m.insert("url".into(), json!(app.url));
            m.insert("auth".into(), json!(app.auth));
            m.insert("computerSignIn".into(), Value::Bool(app.auth != "open"));
            if app.auth == "token" {
                let mut form = json!({
                    "title": format!("Connect {}", app.title), "submit": "Connect",
                    "fields": [{ "id": "token", "title": "Personal access token", "kind": "password" }],
                });
                if app.origin == "catalog" && app.id == "github" {
                    form["help"] = json!("https://github.com/settings/personal-access-tokens/new");
                }
                m.insert("form".into(), form);
            }
        }
        out
    }

    fn computers_json(&self) -> Vec<Value> {
        self.peers.computers(&self.computer_name).into_iter().map(|c| {
            let mut v = json!({ "key": c.key, "name": c.name, "available": c.available, "integrations": c.supports_integrations });
            if c.here { v["here"] = Value::Bool(true); }
            v
        }).collect()
    }

    fn all_agent_bots(&self) -> HashMap<String, Vec<AgentBotRef>> {
        let here = self.peers.computers(&self.computer_name).into_iter().find(|c| c.here).map_or_else(|| "here".into(), |c| c.key);
        let mut by_id = HashMap::new();
        for (agent, list) in self.peers.peer_bots().into_iter().chain(local_agent_bots(&self.bots_dir, &here)) {
            for b in list { by_id.insert(b.id.clone(), (agent.clone(), b)); }
        }
        let mut out: HashMap<String, Vec<AgentBotRef>> = HashMap::new();
        for (agent, b) in by_id.into_values() { out.entry(agent).or_default().push(b); }
        out
    }

    async fn discover_skills(&self) -> (Vec<BuiltinOffer>, Vec<FolderSkill>) {
        let builtins = engine_skill_offers(&self.skills.engine).await;
        let folders = stored_skills(&self.home, &self.skills.skills_dir, None);
        (builtins, folders)
    }

    /// This computer's own skill folders but those of a skill removed everywhere. (Its own by a
    /// removed shared one's name stays: only the shared one is gone.)
    fn not_removed(&self, state: &Installations, folders: Vec<FolderSkill>) -> Vec<FolderSkill> {
        let gone: HashSet<&str> = state.removed_skills.as_deref().into_iter().flatten()
            .filter(|r| r.restored != Some(true)).map(|r| r.name.as_str()).collect();
        let kept: HashSet<PathBuf> = self.installations.kept_own(state).into_iter().map(|s| s.folder).collect();
        folders.into_iter().filter(|f| {
            let base = f.folder.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            kept.contains(&f.folder) || !gone.contains(f.id.as_str()) && !gone.contains(base.as_str())
        }).collect()
    }

    fn skills_here(&self) -> Result<SkillsHere, String> {
        if !self.config.owns_settings() { return Err("This computer’s skills couldn’t be read.".into()); }
        let settings = match self.config.read_settings() {
            SettingsRead::Ok(m) => m,
            SettingsRead::Problem(p) => return Err(format!("The engine's settings file can't be changed from here: {p}")),
        };
        self.skills.clear_skill_trash(now_secs());
        let perms = settings.get("permissions");
        let denied = perms.and_then(Value::as_array).into_iter().flatten().filter_map(|r| {
            (opt(r, "action") == Some("skill") && !matches!(opt(r, "effect")?, "allow" | "ask"))
                .then(|| opt(r, "resource").map(str::to_owned)).flatten()
        }).collect();
        let places = settings.get("skills").and_then(Value::as_array)
            .map(|a| a.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect()).unwrap_or_default();
        let deleted = self.skills.skill_trash_entries().into_iter()
            .map(|e| json!({ "id": str_at(&e, "id"), "title": plain_title(str_at(&e, "name")), "summary": str_at(&e, "description"), "detail": days_left(e["goes"].as_i64().unwrap_or_default() - now_secs()) })).collect();
        Ok(SkillsHere { can_switch: perms.is_none() || perms.is_some_and(Value::is_array), denied, deleted, places })
    }

    /// The page, from this computer's own copy of the list, at once, and whether that list is
    /// confirmed with the main computer (`listState`). What's added shows as added; nothing is
    /// offered to add, nor counted as final, until the list is confirmed. Before the setup is
    /// read after a start, no list: the app shows it loading. Bots likewise while their catalog is
    /// checked and none is known ([`bots_area`]). `readAgainIn` (ms): the page is still being
    /// completed, to be read again then.
    pub async fn catalog_view(&self, query: &HashMap<String, String>) -> (u16, Value) {
        self.wait_for_setup().await;
        let (state, list) = match self.settled_list().await {
            Ok(settled) => settled,
            // Never a leftover standalone installation, nor an empty list in its place.
            Err(_) if self.installations.has_setup_handle() && self.installations.setup_state().is_none() => {
                return (200, json!({
                    "title": "Marketplace", "computers": self.computers_json(), "searchPlaceholder": "Search, or paste a GitHub link",
                    "areas": [], "listState": "checking", "readAgainIn": 1000,
                }));
            }
            Err(e) => return e,
        };
        let known = list.confirmed();
        let check = self.catalog.page_read();
        let cat = self.catalog.catalog();
        let mut app_list = state.apps.clone();
        for a in cat.apps.iter().filter(|a| a.auth != "broker").cloned() {
            if !app_list.iter().any(|x| x.id == a.id) {
                app_list.push(InstalledApp { id: a.id, title: a.title, category: a.category, summary: a.summary, url: a.url, auth: a.auth, origin: "catalog".into(), logo: None, headers: Default::default(), codemode: None, vault_header: None, installation: None });
            }
        }
        let listed_apps = &cat.apps;
        let mut apps: Vec<Value> = futures_util::stream::iter(app_list.into_iter().map(|app| {
            let installed = state.apps.iter().any(|x| x.id == app.id);
            async move {
                let listed = listed_apps.iter().find(|a| a.id == app.id).map(|a| a.digest.as_str());
                let mut card = self.app_card(&app, installed, false, listed).await;
                if installed { self.checklist_card(&app, &mut card, None, None).await; }
                // (Not in this computer's list, which isn't confirmed: it may be added elsewhere.)
                else if !known { card["actions"] = json!([]); }
                card
            }
        })).buffered(4).collect().await;
        let (servers, off_elsewhere) = self.each_computers_own().await;
        self.open_off(&state.apps, &off_elsewhere, &mut apps);
        apps.extend(servers);
        // (Another computer that hasn't said yet how its sign-in stands, or is still receiving the
        // integration: read again for it.)
        let late = apps.iter().any(checklist::settling);

        let (builtins, folders) = self.discover_skills().await;
        let folders = self.not_removed(&state, folders);

        // One skill, one row: by a name the catalog has too, what the person has comes first.
        let inst_map: HashMap<&str, &InstalledSkill> = state.skills.iter().map(|s| (s.name.as_str(), s)).collect();
        let listed: Vec<(&CatalogSkill, Option<&InstalledSkill>)> = cat.skills.iter().filter_map(|s| match inst_map.get(s.id.as_str()) {
            Some(inst) => Self::is_listed(inst, s).then_some((s, Some(*inst))),
            None => (!folders.iter().any(|f| f.id == s.id)).then_some((s, None)),
        }).collect();
        let cat_ids: HashSet<&str> = listed.iter().map(|(s, _)| s.id.as_str()).collect();
        let mut skill_cards: Vec<Value> = listed.iter().map(|(s, inst)| {
            let mut v = json!({ "id": s.id, "title": s.title, "category": s.category, "summary": s.summary, "version": s.version, "origin": "catalog", "installed": inst.is_some() });
            if let Some(inst) = inst {
                if let Some(ver) = &inst.version { v["installedVersion"] = json!(ver); }
                if known && Self::catalog_update(inst, s).is_some() {
                    v["actions"] = json!([{ "id": "update", "title": "Update" }]);
                }
            } else if known { v["actions"] = json!([{ "id": "add", "title": "Install" }]); }
            v
        }).collect();

        for s in &state.skills {
            if cat_ids.contains(s.name.as_str()) { continue; }
            let mut card = card_skill(s, Some(&state));
            card["title"] = json!(opt(&card, "name").unwrap_or(&s.name));
            card["summary"] = json!(str_at(&card, "description"));
            card["category"] = json!(YOUR_SKILLS);
            // (This computer kept an older one by its name, different: its agents use that.)
            if self.files_on_this_box(&s.name) { card["detail"] = json!(format!("{} uses its own version", self.computer_name)); }
            if known && s.source.is_some() && self.source_update(s).is_some() {
                card["actions"] = json!([{ "id": "update", "title": "Update" }]);
            }
            skill_cards.push(card);
        }

        let mut occupied: HashSet<String> = inst_map.keys().chain(cat_ids.iter()).map(|s| (*s).to_owned()).collect();
        for f in folders {
            if !occupied.insert(f.id.clone()) { continue; }
            let own = owned_skill_path(&self.home, &self.skills.skills_dir, &f.folder);
            let mut card = json!({
                "id": f.id, "title": f.title, "summary": f.summary, "location": f.folder.to_string_lossy(),
                "category": YOUR_SKILLS, "origin": "found", "installed": true, "actions": if own { vec![remove_action(&f.title, SkillRemoval::Computer(&self.computer_name))] } else { vec![] },
            });
            if !own { card["switchWhy"] = json!("Project skills are managed in the project."); }
            // (Not in the shared library: one older than it, or one that differs from another
            // computer's by its name.)
            else { card["detail"] = json!(format!("Only on {}", self.computer_name)); }
            skill_cards.push(card);
        }
        let mut bi_list: Vec<(BuiltinSkill, bool)> = builtins.into_iter().map(|b| { let r = removal_for(&state, &b.skill.id).is_some(); (b.skill, r) }).collect();
        for rem in state.removed_skills.as_deref().into_iter().flatten() {
            if rem.restored != Some(true) && let Some(b) = &rem.builtin { bi_list.push((b.clone(), true)); }
        }
        for (b, is_rem) in bi_list {
            if !occupied.insert(b.id.clone()) { continue; }
            skill_cards.push(json!({
                "id": b.id, "title": b.title, "summary": b.summary, "location": "Built in",
                "category": if is_rem { "Built In" } else { YOUR_SKILLS }, "origin": if is_rem { "catalog" } else { "found" },
                "installed": !is_rem, "actions": if !is_rem { json!([remove_action(&b.title, SkillRemoval::Builtin)]) } else if known { json!([{ "id": "add", "title": "Install" }]) } else { json!([]) },
            }));
        }

        let here = self.skills_here();
        if let Ok(ref h) = here {
            for item in &mut skill_cards {
                if item.get("installed").and_then(Value::as_bool) == Some(true) {
                    h.switch(item);
                }
            }
        }
        let here_json = match here {
            Err(problem) => json!({ "problem": problem }),
            Ok(h) => {
                let mut seen_folders = HashSet::new();
                let deleted: Vec<Value> = h.deleted.into_iter().filter(|item| {
                    let Some(arch) = archived_skill(&self.skills.trash_dir, str_at(item, "id")) else { return true };
                    arch.key.is_empty() || !arch.managed || state.removed_skills.iter().flatten()
                        .any(|r| r.name == arch.name && r.key == arch.key && (r.restored == Some(true) || seen_folders.insert(arch.folder.clone())))
                }).collect();
                let places: Vec<Value> = h.places.iter().enumerate().map(|(i, p)| json!({ "id": i.to_string(), "title": p })).collect();
                json!({
                    "computer": self.computer_name, "switchTitle": format!("Use on {}", self.computer_name),
                    "deleted": { "title": "Recently Deleted", "note": "Deleted skills are kept for 30 days, then removed for good.", "items": deleted, "action": { "id": "restore", "title": "Restore" } },
                    "places": {
                        "title": "Other Places", "note": "A folder, or the address of a skill catalog with an index.json, where agents also find skills.",
                        "items": places, "remove": { "id": "remove", "title": "Remove" },
                        "add": { "id": "add", "title": "Add Place", "form": { "title": "Add a Place", "submit": "Add", "fields": [{ "id": "place", "title": "A folder, or the address of a skill catalog" }] } },
                    }
                })
            }
        };

        let added_bots = self.all_agent_bots();
        let agents: Vec<Value> = cat.offered_agents().map(|a| {
            let bot_count = added_bots.get(&a.id).map_or(0, Vec::len);
            let mut parts: Vec<String> = a.apps.iter().map(|id| cat.apps.iter().find(|x| x.id == *id).map_or(id.clone(), |x| x.title.clone())).collect();
            parts.push(plural(a.skills.len(), "skill"));
            if bot_count > 0 { parts.push(format!("{} added", plural(bot_count, "bot"))); }
            let mut card = json!({
                "id": a.id, "title": a.title, "category": a.category, "summary": a.summary, "version": a.version, "digest": a.digest,
                "apps": a.apps, "skills": a.skills, "suggestedModel": a.suggested_model, "routines": a.routines,
                "botCount": bot_count, "detail": parts.join(" · "), "actions": [{ "id": "add", "title": "Add" }],
            });
            if let Some(look) = &a.look { card["look"] = json!(look); }
            card
        }).collect();

        let mut page = page::page(&apps, &skill_cards, &list, self.waits.rows());
        if check == CatalogCheck::Failed { page["catalogLate"] = json!(NOT_REFRESHED); }
        let mut skills_area = build_area("skills", "Skills", skill_cards, query, json!([
            { "id": "preview", "title": "Add from Link or Folder", "form": preview_form() },
            { "id": "create", "title": "New Skill", "form": create_form() },
        ]));
        skills_area["here"] = here_json;

        let apps_area = build_area("apps", "Integrations", apps, query, json!([{
            "id": "custom", "title": "Add Integration",
            "form": { "title": "Add Integration", "submit": "Add", "fields": [
                { "id": "input", "title": "Link or command", "placeholder": "https://example.com/mcp" },
            ] }
        }]));
        let areas: Vec<Value> = [Some(apps_area), bots_area(agents, query, check), Some(skills_area)].into_iter().flatten().collect();
        let mut answer = json!({
            "title": "Marketplace", "computers": self.computers_json(), "searchPlaceholder": "Search, or paste a GitHub link",
            "areas": areas, "page": page,
        });
        answer["listState"] = json!(list.id());
        if !known { unconfirmed_areas(&mut answer, &list); }
        if let Some(ms) = list.read_again_in().into_iter().chain(late.then_some(3000)).chain((check == CatalogCheck::Checking).then_some(1000)).min() { answer["readAgainIn"] = json!(ms); }
        (200, answer)
    }

    pub async fn shared_mutation(&self, item: &str, body: &Value) -> (u16, Value) {
        let res = self.installations.save(|mut state| match item {
            "save-app" | "replace-app" => {
                let mut app: InstalledApp = serde_json::from_value(body.get("app").cloned().unwrap_or(Value::Null)).map_err(|_| no(404, MISSING))?;
                if !valid_installed_app(&app) { return Err(no(404, MISSING)); }
                let mut existing: Vec<_> = state.apps.iter().filter(|a| a.id != app.id && duplicates::same_endpoint(&a.url, &app.url))
                    .map(|a| json!({"id":a.id,"revision":duplicates::app_revision(a)})).collect();
                existing.sort_by(|a,b| a["id"].as_str().cmp(&b["id"].as_str()));
                if (item == "replace-app" && body["replaceApps"] != json!(existing)) || (item == "save-app" && !existing.is_empty()) {
                    return Err((409,json!({"message":"The existing integration changed. Check the address again.","existing":existing})));
                }
                state.removed_apps.extend(existing.iter().filter_map(|e| e["id"].as_str().map(str::to_owned)));
                if let Some(b) = state.apps.iter().find(|a| a.id == app.id) {
                    if body["rejectTaken"] == true || b.url != app.url || b.auth != app.auth || b.origin != app.origin || b.vault_header != app.vault_header || b.headers != app.headers || b.codemode != app.codemode {
                        return Err(no(409, "An app already uses that name."));
                    }
                    if existing.is_empty() { return Err((200,json!({"installed":true}))); }
                    state.apps.retain(|a| !existing.iter().any(|e| e["id"] == a.id));
                    return Ok(state);
                }
                state.apps.retain(|a| !existing.iter().any(|e| e["id"] == a.id));
                if state.apps.len() >= 60 { return Err(no(413, "Remove an app before adding another.")); }
                // Only the main assigns the new identity. First-time installs keep the
                // beta.57 credential format; re-adds must not inherit an old sign-in.
                let readded = state.removed_apps.remove(&app.id);
                if app.vault_header.is_none() { app.installation = readded.then(random_uuid_v4); }
                state.apps.push(app);
                Ok(state)
            }
            "adopt-skill" => {
                let skill: InstalledSkill = serde_json::from_value(body["skill"].clone()).map_err(|_| no(400,"Invalid old skill."))?;
                if !valid_installed_skill(&skill) { return Err(no(422,"This old skill cannot be shared.")); }
                if let Some(old) = state.skills.iter_mut().find(|s| s.name == skill.name) {
                    if link_again(old, &skill) { return Ok(state); }
                    if own_skills::package_digest(&old.files) == own_skills::package_digest(&skill.files) && old.source == skill.source {
                        return Err((200,json!({"installed":true})));
                    }
                    return Err(no(409,"Different skills use the same name. Neither copy was changed."));
                }
                if removal_for(&state,&skill.name).is_some() { return Err(no(409,"This skill has been deleted elsewhere. Restore it first.")); }
                if self.files_on_this_box(&skill.name) && !self.skills.matching_legacy(&crate::skills::store::SkillPackage {name:skill.name.clone(),files:skill.files.clone(),source:skill.source.clone()}) {
                    return Err(no(409,"Different skills use the same name on the main computer. Neither copy was changed."));
                }
                state.skills.push(skill);
                Ok(state)
            }
            "edit-skill" => {
                let skill: InstalledSkill = serde_json::from_value(body["skill"].clone()).map_err(|_| no(400, "Invalid skill."))?;
                if !valid_installed_skill(&skill) { return Err(no(422, "The skill’s files are invalid or too large.")); }
                let original = opt(body, "original");
                let old = original.and_then(|id| state.skills.iter().find(|s| s.name == id));
                if original.is_some() && (old.is_none() || old.map(skill_revision).as_deref() != opt(body, "was")) { return Err(no(409, "The skill changed elsewhere. Read it again before saving.")); }
                if old.is_some_and(|s| s.source.is_some() || s.origin == "catalog") { return Err(no(409, "This skill cannot be edited.")); }
                if original != Some(skill.name.as_str()) && state.skills.iter().any(|s| s.name == skill.name) || self.files_on_this_box(&skill.name) { return Err(no(409, "There’s a skill with that name already.")); }
                state.skills.retain(|s| Some(s.name.as_str()) != original);
                install_skill(&mut state, skill);
                Ok(state)
            }
            "save-skill" => {
                let skill: InstalledSkill = serde_json::from_value(body.get("skill").cloned().unwrap_or(Value::Null)).map_err(|_| no(404, MISSING))?;
                if !valid_installed_skill(&skill) { return Err(no(422, "The skill’s files are invalid or too large.")); }
                if state.skills.iter_mut().find(|s| s.name == skill.name).is_some_and(|old| link_again(old, &skill)) { return Ok(state); }
                let old = state.skills.iter().find(|s| s.name == skill.name);
                if body["rejectTaken"] == true && (old.is_some()
                    || removal_for(&state, &skill.name).is_some()
                    || self.files_on_this_box(&skill.name)
                    || stored_skills(&self.home, &self.skills.skills_dir, None).iter().any(|f| f.id == skill.name))
                { return Err(no(409, "A skill already uses that name.")); }
                if old.is_some_and(|o| skill_revision(o) == skill_revision(&skill)) { return Err((200, json!({ "installed": true }))); }
                // A card supplies the installation revision. Older clients
                // still send the package revision when saving an update.
                if old.map(|s| installation_revision(&state, s)).as_deref() != opt(body, "was")
                    && old.map(skill_revision).as_deref() != opt(body, "was")
                { return Err(no(409, "The installed skill changed. Read it again first.")); }
                if self.files_on_this_box(&skill.name) { return Err(no(409, "A skill with that name already exists on the main computer.")); }
                state.skills.retain(|s| s.name != skill.name);
                install_skill(&mut state, skill);
                Ok(state)
            }
            "agent-skills" => {
                let (id, ver) = (str_at(body, "id"), str_at(body, "version"));
                let cat = self.catalog.catalog();
                let Some(agent) = cat.offered_agents().find(|a| a.id == id && a.version == ver && as_shown(body, &a.digest)) else {
                    return Err(no(409, BOT_CHANGED));
                };
                if let Some(refused) = self.another_skill(agent, &state) { return Err(refused); }
                let add: Vec<InstalledSkill> = agent.skills.iter().filter(|sid| !state.skills.iter().any(|s| s.name == **sid))
                    .filter_map(|sid| cat.skills.iter().find(|s| s.id == *sid).map(Self::offer_skill)).collect();
                if add.iter().any(|s| self.files_on_this_box(&s.name)) { return Err(no(409, "A skill required by this bot already exists as a local skill on the main computer.")); }
                if add.is_empty() { return Err((200, json!({ "installed": true }))); }
                if let Some(rems) = &mut state.removed_skills { rems.retain(|r| !add.iter().any(|a| a.name == r.name)); }
                state.skills.extend(add);
                Ok(state)
            }
            "rename-app" => {
                let id = opt(body, "id").filter(|s| is_item_id(s)).ok_or_else(|| no(404, MISSING))?;
                let title = opt(body, "name").map(str::trim).filter(|s| !s.is_empty() && s.len() <= 100 && !s.chars().any(char::is_control))
                    .ok_or_else(|| no(400, "Enter a name for the integration."))?;
                let app = state.apps.iter_mut().find(|a| a.id == id && a.origin == "custom").ok_or_else(|| no(404, MISSING))?;
                if opt(body, "was") != Some(duplicates::app_revision(app).as_str()) {
                    return Err(no(409, "The integration changed. Read it again first."));
                }
                app.title = title.to_owned();
                Ok(state)
            }
            "remove-app" => {
                let id = opt(body, "id").filter(|s| is_item_id(s)).ok_or_else(|| no(404, MISSING))?;
                // Even an already absent entry is confirmed by a committed revision.
                if state.apps.iter().any(|a| a.id == id) {
                    state.removed_apps.insert(id.to_owned());
                }
                state.apps.retain(|a| a.id != id);
                Ok(state)
            }
            "remove-skill" | "remove-skill-everywhere" => {
                let id = opt(body, "id").filter(|s| is_skill_folder(s)).ok_or_else(|| no(404, MISSING))?;
                let old = state.skills.iter().find(|s| s.name == id).cloned();
                if removal_for(&state, id).is_some() || (item == "remove-skill" && old.is_none()) { return Err((200, json!({ "installed": false }))); }
                let ok = match &old { Some(o) => opt(body, "was") == Some(installation_revision(&state, o).as_str()), None => body.get("managed").and_then(Value::as_bool) != Some(true) };
                if !ok { return Err(no(409, "The installed skill changed. Read it again first.")); }
                let builtin = body.get("builtin").and_then(|v| serde_json::from_value::<BuiltinSkill>(v.clone()).ok())
                    .filter(|b| b.id == id && !b.title.is_empty() && b.title.len() <= 1024 && b.summary.len() <= 4096);
                let removed = RemovedSkill {
                    name: id.into(), key: random_uuid_v4(), restored: None, builtin,
                    managed: old.map(|o| RemovedManaged { origin: o.origin, version: o.version, source: o.source }),
                };
                state.skills.retain(|s| s.name != id);
                let rems = state.removed_skills.get_or_insert_with(Vec::new);
                // Keep earlier restored removal keys: their archives stay visible as conflicts
                // in Recently Deleted, while only the current removal is active.
                rems.retain(|r| r.name != id || r.restored == Some(true));
                rems.push(removed);
                Ok(state)
            }
            "restore-skill" => {
                let id = opt(body, "id").filter(|s| is_skill_folder(s)).ok_or_else(|| no(404, MISSING))?;
                let rem = removal_for(&state, id).filter(|r| opt(body, "key") == Some(r.key.as_str())).cloned()
                    .ok_or_else(|| no(409, "This skill’s removal changed. Read it again first."))?;
                let restored_skill = if let Some(m) = &rem.managed {
                    let files: Vec<SkillFile> = serde_json::from_value(body.get("files").cloned().unwrap_or(Value::Null)).map_err(|_| no(422, "The archived skill’s files could not be verified."))?;
                    let s = InstalledSkill { name: id.into(), files, source: m.source.clone(), origin: m.origin.clone(), version: m.version.clone() };
                    if !valid_installed_skill(&s) { return Err(no(422, "The archived skill’s files could not be verified.")); }
                    Some(s)
                } else { None };
                if state.skills.iter().any(|s| s.name == id) { return Err(no(409, "A skill already uses that name.")); }
                if let Some(s) = restored_skill { state.skills.push(s); }
                if let Some(rems) = &mut state.removed_skills {
                    for r in rems.iter_mut() {
                        if r.name == rem.name && r.key == rem.key { *r = RemovedSkill { name: r.name.clone(), key: r.key.clone(), restored: Some(true), builtin: None, managed: None }; }
                    }
                }
                Ok(state)
            }
            _ => Err(no(404, MISSING)),
        }).await;

        match res {
            SaveOutcome::Saved { state, receipt } => {
                let mut out = json!({ "problems": self.reconcile(Some(&state), &[]).await });
                if matches!(item, "remove-app" | "save-app" | "replace-app") {
                    self.connections.clean_removed_connections().await;
                }
                if let Some(r) = receipt { out["receipt"] = r; }
                (200, out)
            }
            SaveOutcome::Done { status: 200, mut value } => {
                if let Some(m) = value.as_object_mut() { m.insert("problems".into(), json!(self.reconcile(None, &[]).await)); }
                (200, value)
            }
            SaveOutcome::Done { status, value } => (status, value),
        }
    }

    async fn save(&self, item: &str, body: Value, places: &[PathBuf]) -> (u16, Value) {
        let new = matches!(item, "save-skill" | "edit-skill") && body["was"].is_null();
        if new && item == "save-skill" && let Some(why) = self.unportable_new_skill(&body["skill"]) { return no(422, &why); }
        let saved = self.save_where_kept(item, body, places).await;
        if new && saved.0 == 200 {
            kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed {
                feature: Some(kuvo_telemetry::catalog::Feature::MarketplaceInstalled),
            });
        }
        saved
    }

    /// Every way to add a skill ends in `save`, so its file names are checked there, once.
    /// One that's installed already is never refused for them.
    fn unportable_new_skill(&self, skill: &Value) -> Option<String> {
        let skill: InstalledSkill = serde_json::from_value(skill.clone()).ok()?;
        let state = self.read_state().ok()?;
        if state.skills.iter().any(|had| had.name == skill.name) { return None; }
        own_skills::unportable(&skill)
    }

    async fn save_where_kept(&self, item: &str, body: Value, places: &[PathBuf]) -> (u16, Value) {
        if let Err(answer) = self.require_setup_view() { return answer; }
        if let Some(setup) = self.installations.setup_state() && !setup.main_here {
            let comps = self.peers.computers(&self.computer_name);
            let Some(p) = comps.iter().find(|c| c.key == setup.primary) else {
                return no(503, "Marketplace changes are waiting for the main computer.");
            };
            if matches!(item, "remove-skill-everywhere" | "restore-skill") && !p.supports_skill_removal {
                return no(409, &format!("{}, your main computer, needs a newer version of Kuvo to remove or restore skills for all your computers. Try again after Kuvo updates automatically.", p.name));
            }
            if !p.present && !p.standby { return no(409, &format!("{}, your main computer, isn’t answering, so nothing was changed. Try again once it’s back.", p.name)); }
            if !p.available && !p.standby { return no(409, &format!("{}, your main computer, needs a newer version of Kuvo for Marketplace changes. Try again after Kuvo updates automatically.", p.name)); }
            let removal = (item == "remove-app").then(|| str_at(&body, "id").to_owned());
            let mut body = body;
            let github = body["skill"]["origin"] == "github" || item == "restore-skill";
            let files = if item == "restore-skill" { body.get_mut("files") }
                else { body.get_mut("skill").and_then(|s| s.get_mut("files")) };
            if let Some(files) = files.filter(|v| v.is_array())
                && let Err(answer) = self.send_files(&p.key, &p.name, files, github).await {
                return answer;
            }
            body["largeSkills"] = json!(true);
            body["skillFiles"] = kuvo_setup::marketplace_data::blobs::known(setup.value.as_ref());
            let changes_app = matches!(item, "save-app" | "replace-app" | "rename-app" | "remove-app");
            let wants_snapshot = changes_app || matches!(item, "edit-skill" | "adopt-skill");
            if p.supports_app_snapshot && wants_snapshot {
                body["wantSnapshot"] = json!(true);
            }
            let mut result = self.peers.forward(&p.key, PeerAct { method: "POST".into(), item: item.into(), body }).await;
            if result.0 == 200 && wants_snapshot {
                let snapshot = result.1.as_object_mut().and_then(|v| v.remove("installationSnapshot"));
                let accepted = match snapshot {
                    Some(snapshot) => self.accept_files(&p.key, snapshot).await.is_ok(),
                    None => false,
                };
                // (The main's signed list, as it is after the change: this computer's is its.)
                if accepted { self.list.confirmed_by(&p.key); }
                if let Some(id) = removal {
                    // A successful peer exchange alone is not a successful deletion.
                    if self.installations.confirm_removal(&id, setup.sequence, result.1["receipt"].clone()).await.is_err() {
                        return no(409, &format!("{} couldn’t confirm the removal. Check Marketplace again before retrying.", p.name));
                    }
                }
                if accepted && matches!(item,"edit-skill"|"adopt-skill") { self.reconcile(None,&[]).await; }
                if changes_app && (accepted || item == "remove-app") {
                    self.connections.project_apps(None).await;
                    self.connections.clean_removed_connections().await;
                }
            }
            return result;
        }
        let (st, mut val) = self.shared_mutation(item, &body).await;
        if st == 200 && !places.is_empty() && let Some(m) = val.as_object_mut() {
            m.insert("problems".into(), json!(self.reconcile(None, places).await));
        }
        (st, val)
    }

    async fn save_skill_with_id(&self, sk: InstalledSkill, was: Option<&Value>) -> (u16, Value) {
        if self.files_on_this_box(&sk.name) { return no(409, "A local skill already uses that name."); }
        let id = sk.name.clone();
        let (st, mut v) = self.save("save-skill", json!({ "skill": sk, "was": was }), &[]).await;
        if let Some(m) = v.as_object_mut() { m.insert("id".into(), json!(id)); }
        (st, v)
    }

    /// Immediate peer operations are not accepted on the durable Marketplace act lane.
    pub async fn marketplace_memory_sign_in(&self, act: PeerAct) -> (u16, Value) {
        if act.method != "POST" || !kuvo_peers::memory_read::marketplace_sign_in_item(&act.item) {
            return no(400, "Choose a computer sign-in.");
        }
        self.connection_for_peer(&act).await
    }

    pub async fn marketplace_for_peer(&self, mut act: PeerAct) -> (u16, Value) {
        if kuvo_peers::memory_read::marketplace_sign_in_item(&act.item) {
            return no(400, "This sign-in needs a live computer connection.");
        }
        if act.method == "GET" && act.item == "skill-name-check" {
            return self.local_skill_name(&act.body).await;
        }
        if act.method == "GET" && act.item == "large-skills" {
            use kuvo_setup::marketplace_data::blobs;
            let mut live = self.installations.setup_state().and_then(|s| s.value)
                .map(|doc| blobs::references(&doc)).unwrap_or_default();
            // A manifest alone is no proof that we can supply the bytes. Let
            // the sender repair missing or corrupt files before its mutation.
            let mut remaining = kuvo_store::skills::SKILL_BYTES;
            let have: Vec<_> = act.body["wanted"].as_array().into_iter().flatten()
                .take(kuvo_store::skills::SKILL_FILES)
                .filter_map(Value::as_str)
                .filter_map(|hash| {
                    let n = live.remove(hash)?;
                    remaining = remaining.checked_sub(n)?;
                    blobs::read(&self.home, hash, n).map(|_| hash)
                })
                .collect();
            return (200, json!({"largeSkills": true, "skillFiles":true, "have":have}));
        }
        if act.item == "skill-files" {
            return self.files_for_peer(&act).map(|page| (200, page)).unwrap_or_else(|answer| answer);
        }
        if act.body["largeSkills"] != true
            && (act.item == "installation-snapshot" || act.body["wantSnapshot"] == true)
            && self.installations.setup_state().and_then(|s| s.value)
                .is_some_and(|value| kuvo_setup::marketplace_data::needs_large_skills(&value))
        {
            // Older clients confirm their list before showing a local sign-in.
            // A matching revision needs no skill bytes. Ask the main to verify
            // it under its lease and never forward a newer, incompatible list.
            if act.method == "GET" && act.item == "installation-snapshot"
                && let Some(sequence) = act.body["sequence"].as_u64()
                && self.installations.setup_state().is_some_and(|s| s.sequence == sequence)
                && matches!(self.installations.snapshot(Some(sequence)).await, Ok(Value::Null))
            {
                return (200, Value::Null);
            }
            return no(409, "This computer needs a newer version of Kuvo to sync larger skills. Try again after it updates.");
        }
        if act.method == "GET" && act.item == "installation-snapshot" {
            return match self.installations.snapshot_for(act.body["sequence"].as_u64(), &act.body["skillFiles"]).await {
                Ok(value) => (200, value),
                Err(_) => no(503, "Marketplace is waiting for the main computer."),
            };
        }
        if act.method == "POST" && act.item.starts_with("app-connection/") {
            return self.connection_for_peer(&act).await;
        }
        if act.method == "POST" && matches!(act.item.as_str(), "endpoint-duplicates" | "replace-endpoint") {
            return self.local_duplicates(&act.body, act.item == "replace-endpoint");
        }
        if act.method == "GET" && act.item == "local-integrations" {
            let mut own = json!({ "items": self.local_integration_cards().await });
            // (Those signed in to say it with their sign-in.)
            let off: Vec<String> = self.read_state().map(|state| state.apps).unwrap_or_default().into_iter()
                .filter(|app| app.auth == "open" && self.installations.off_here(app)).map(|app| app.id).collect();
            if !off.is_empty() { own["off"] = json!(off); }
            return (200, own);
        }
        if act.method == "POST" && matches!(act.item.as_str(), "check-local" | "add-local" | "remove-local" | "turn-off-local" | "turn-on-local") {
            let (status, mut value) = self.local_action(&act.item, &act.body);
            if status == 200 && custom::turns(&act.item) {
                let server = str_at(&value, "server").to_owned();
                value["card"] = self.server_card(&server).await;
                self.server_switched(&server, value["card"].clone());
            }
            return (status, value);
        }
        if act.method == "POST" && matches!(act.item.as_str(), "save-app" | "replace-app" | "rename-app" | "save-skill" | "edit-skill" | "adopt-skill" | "remove-app" | "remove-skill" | "remove-skill-everywhere" | "restore-skill" | "agent-skills") {
            if self.installations.setup_state().is_none_or(|s| !s.main_here) { return no(409, "Marketplace changes are waiting for the main computer."); }
            let files = if act.item == "restore-skill" { act.body.get_mut("files") }
                else { act.body.get_mut("skill").and_then(|s| s.get_mut("files")) };
            if let Some(files) = files && let Err(answer) = self.expand_files(files) { return answer; }
            if act.item == "agent-skills" { self.agent_asked_for(str_at(&act.body, "id"), &act.body).await; }
            let mut result = self.shared_mutation(&act.item, &act.body).await;
            if result.0 == 200 && act.body["wantSnapshot"] == true && matches!(act.item.as_str(), "save-app" | "replace-app" | "rename-app" | "remove-app" | "edit-skill" | "adopt-skill")
                && let Ok(snapshot) = self.installations.snapshot_for(None, &act.body["skillFiles"]).await
                && !snapshot.is_null()
            {
                result.1["installationSnapshot"] = snapshot;
            }
            return result;
        }
        if let Some(id) = act.item.strip_prefix("options/") && act.method == "GET" {
            let found = self.catalog.offered_agents().into_iter().find(|a| a.id == id)
                .map(|a| async move { (200, self.agent_options(&a).await) });
            return match found { Some(options) => options.await, None => no(404, MISSING) };
        }
        if let Some(id) = act.item.strip_prefix("add-agent/") && act.method == "POST" {
            return match self.agent_asked_for(id, &act.body).await {
                Some(a) => self.add_agent_local(&a, &act.body, false).await,
                None => no(404, MISSING),
            };
        }
        no(404, MISSING)
    }

    /// One of Kuvo's own, or one that came with an agent and was removed: added as it was last seen
    /// (`version` and `revision`), in place of `was`.
    async fn add_listed(&self, state: &Installations, id: &str, body: &Value) -> (u16, Value) {
        if let Some(listed) = self.catalog.catalog().skills.into_iter().find(|skill| skill.id == id) {
            let offered = Self::offer_skill(&listed);
            if opt(body, "version") != Some(listed.version.as_str()) || opt(body, "revision") != Some(skill_revision(&offered).as_str()) {
                return no(409, "Review the current version before installing it.");
            }
            if self.files_on_this_box(id) || state.skills.iter().any(|had| had.name == id && !Self::is_listed(had, &listed)) {
                return no(409, "You have a skill of your own with this name. It stays as it is.");
            }
            return self.save("save-skill", json!({ "skill": offered, "was": body.get("was") }), &[]).await;
        }
        let Some((removed, builtin)) = removal_for(state, id).and_then(|removed| Some((removed, removed.builtin.as_ref()?))) else { return no(404, MISSING) };
        let available = builtin_available(builtin);
        if body.get("version") != available.get("version") || body.get("revision") != available.get("revision") {
            return no(409, "Review the skill before adding it.");
        }
        self.save("restore-skill", json!({ "id": id, "key": removed.key }), &[]).await
    }

    /// A GitHub skill as its repository has it now, or at `at`, under the name it has here.
    async fn newest_at(&self, source: &crate::skills::store::SkillSource, at: Option<&str>, name: &str) -> Result<InstalledSkill, SkillFailure> {
        self.skill_library.github_skill(&github_source_body(source, at), false).await.and_then(|package| look::renamed(package, Some(name)))
    }

    fn stage_preview(&self, skill: InstalledSkill) -> (u16, Value) {
        let (now, id) = (Instant::now(), skill_revision(&skill));
        if let Ok(mut map) = self.previews.lock() {
            map.retain(|_, v| v.expires > now);
            map.remove(&id);
            // Keep the twelve-entry ceiling, with room for two full GitHub previews.
            let size = |s: &InstalledSkill| s.files.iter().map(|f| f.data.len()).sum::<usize>();
            let mut bytes = size(&skill) + map.values().map(|v| size(&v.skill)).sum::<usize>();
            while map.len() >= 12 || bytes > 8 * 1024 * 1024 + 1024 {
                let Some(oldest) = map.iter().min_by_key(|(_, v)| v.expires).map(|(k, _)| k.clone()) else { break };
                if let Some(old) = map.remove(&oldest) { bytes -= size(&old.skill); }
            }
            map.insert(id.clone(), PreviewEntry { skill: skill.clone(), expires: now + Duration::from_secs(15 * 60) });
        }
        (200, json!({ "preview": id, "skill": card_skill(&skill, None), "installed": false, "files": skill_md_first(&skill.files), "action": { "id": "install", "title": "Install Skill" } }))
    }

    fn find_preview(&self, raw: Option<&str>) -> Option<InstalledSkill> {
        let id = raw.filter(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))?;
        self.previews.lock().ok()?.get(id).filter(|e| e.expires > Instant::now()).map(|e| e.skill.clone())
    }

    /// Released New Bot sends its catalog pick to this computer without the Add sheet's
    /// version or computer key. It otherwise goes through the same catalog installation.
    pub async fn add_template(&self, agent: &CatalogAgent, mut body: Value, start_job: bool) -> (u16, Value) {
        let comps = self.peers.computers(&self.computer_name);
        let Some(comp) = comps.iter().find(|c| c.here) else { return no(503, "This computer isn’t ready yet."); };
        body["version"] = json!(agent.version);
        if body.get("request").is_none() { body["request"] = json!(random_uuid_v4()); }
        self.add_agent(agent, comp, body, start_job).await
    }

    /// The one path for installing a catalog bot, independent of which screen started it.
    async fn add_agent(&self, agent: &CatalogAgent, comp: &MarketplaceComputer, mut body: Value, start_job: bool) -> (u16, Value) {
        if !as_shown(&body, &agent.digest) { return no(409, BOT_CHANGED); }
        if opt(&body, "version") != Some(agent.version.as_str()) { return no(409, "Review the current version before adding this bot."); }
        // Marketplace scopes are private to a bot's workspace, never another project's files.
        if body.get("project").is_some_and(|p| !p.is_null()) {
            return no(400, "A Marketplace bot starts in its own folder.");
        }
        let saved = self.save("agent-skills", json!({ "id": agent.id, "version": agent.version, "digest": agent.digest }), &[]).await;
        // (The main computer's list is another one: this computer's is checked, to be read again.)
        if saved.0 == 409 { self.catalog.page_read(); }
        if saved.0 != 200 { return saved; }
        body["digest"] = json!(agent.digest);
        if comp.here {
            self.add_agent_local(agent, &body, start_job).await
        } else {
            self.peers.forward(&comp.key, PeerAct { method: "POST".into(), item: format!("add-agent/{}", agent.id), body }).await
        }
    }

    async fn add_agent_local(&self, agent: &CatalogAgent, body: &Value, start_job: bool) -> (u16, Value) {
        if body.get("project").is_some_and(|p| !p.is_null()) {
            return no(400, "A Marketplace bot starts in its own folder.");
        }
        let problems = self.reconcile(None, &[]).await;
        if !problems.is_empty() { return no(409, &problems[0]); }
        let model = body.get("model").filter(|m| m.get("id").is_some_and(Value::is_string) && m.get("providerID").is_some_and(Value::is_string));
        let model_ok = model.is_some_and(|m| str_at(m, "providerID") != "auto");
        let routines_ok = body.get("routines").is_none_or(|v| v.as_array().is_some_and(|a| a.iter().all(|id| id.as_str().is_some_and(|s| agent.routines.iter().any(|r| r.id == s)))));
        let request = str_at(body, "request");
        if !valid_request_id(request) || !model_ok || !body.get("routine").is_none_or(Value::is_boolean) || !routines_ok {
            return no(400, "Choose a model and account, and send the original Add request ID.");
        }
        if opt(body, "version") != Some(agent.version.as_str()) || !as_shown(body, &agent.digest) {
            return no(409, BOT_CHANGED);
        }
        let Some(bots) = self.agent_bots.get() else {
            return no(503, "This computer’s bots aren’t ready yet. Try again in a moment.");
        };
        // The same request again: the bot it made, once.
        let made = std::fs::read_dir(&self.bots_dir).into_iter().flatten().flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|id| id.starts_with("bot_"))
            .find_map(|id| marketplace_scope(&self.bots_dir.join(&id).join("workspace")).filter(|scope| scope.request == request).map(|scope| (id, scope)));
        if let Some((id, scope)) = made {
            if scope.agent != agent.id { return no(409, "Use a new request ID for another bot."); }
            return match bots.listed(&id) {
                Some(bot) => (201, json!({ "bot": bot, "firstMessage": null })),
                None => no(409, "Use a new request ID for another bot."),
            };
        }
        let state = match self.read_state() { Ok(s) => s, Err(e) => return e };
        let here = if self.is_mac { "this Mac" } else { "this machine" };
        let mut all_ready = true;
        for id in &agent.apps {
            let ready = match state.apps.iter().find(|a| a.id == *id) {
                Some(a) => self.connections.connection_state(a).await == "ready",
                None => false,
            };
            if !ready { all_ready = false; break; }
        }
        if !all_ready {
            return no(409, &format!("Connect the required apps on {here} before adding this bot."));
        }
        if agent.skills.iter().any(|id| !state.skills.iter().any(|s| s.name == *id)) {
            return no(409, "This computer is still receiving the required skills. Try again shortly.");
        }
        // (The main computer checks this too, from the version that names it on.)
        if let Some(refused) = self.another_skill(agent, &state) { return refused; }
        let model = model.cloned().unwrap_or_default();
        // (The engine started for one of its models; a coding agent's runs without it.)
        let start = !bots.runs_with_agents(&model);
        let runs = bots.offered(Some(&model), start).await.is_some_and(|offered| offered_includes(&offered, &model));
        if !runs { return no(422, "Choose a model and account available on this computer."); }
        let scope = MarketplaceScope {
            agent: agent.id.clone(), version: agent.version.clone(), request: request.to_owned(),
            apps: agent.apps.clone(), skills: agent.skills.clone(),
        };
        let (routines, chosen) = (agent.routines.clone(), body.get("routines").and_then(Value::as_array).cloned());
        let turned_on = body.get("routine") == Some(&Value::Bool(true));
        let prepare = move |folder: &Path, directory: &Path| -> std::io::Result<()> {
            let text = serde_json::to_vec(&scope).map_err(std::io::Error::other)?;
            kuvo_store::files::write_atomic(&directory.join(MARKETPLACE_SCOPE), &text)?;
            project_bot_scope(directory, &scope, &state).map_err(std::io::Error::other)?;
            if routines.is_empty() { return Ok(()); }
            let now = kuvo_store::now_secs();
            // `routines`: the ones turned on, scheduled and running; none on, every one
            // scheduled, paused (unless `routine` turns them all on).
            let picked: Vec<_> = routines.iter().filter(|routine| chosen.as_ref().is_some_and(|chosen| chosen.contains(&json!(routine.id)))).collect();
            if !picked.is_empty() {
                return seed_routines(folder, &picked, false, now);
            }
            seed_routines(folder, &routines.iter().collect::<Vec<_>>(), !turned_on, now)
        };
        let name = body.get("name").filter(|name| !name.is_null()).cloned().unwrap_or_else(|| json!(agent.title));
        let mut given = json!({ "request": request, "name": name, "model": model });
        if let Some(look) = body.get("look").filter(|look| !look.is_null()) {
            given["look"] = look.clone();
        } else if let Some(look) = &agent.look {
            given["look"] = json!(look);
        }
        if let Some(personality) = body.get("personality") {
            given["personality"] = personality.clone();
        } else if let Some(personality) = &agent.personality {
            given["personality"] = json!(personality);
        }
        if let Some(job) = body.get("job") { given["job"] = job.clone(); }
        if start_job { given["startJob"] = json!(true); }
        bots.make(given, AgentSetup { line: agent.summary.clone(), details: agent.instructions.clone(), prepare: Box::new(prepare) }).await
    }

    fn require_app(&self, id: &str) -> Result<InstalledApp, (u16, Value)> {
        let state = self.read_state()?;
        if let Some(app) = state.apps.into_iter().find(|a| a.id == id) { return Ok(app); }
        if self.catalog_app(id).is_some() {
            return Err(no(409, "Add the app first. Wait for the setup to deliver the change if you added it on another computer."));
        }
        Err(no(404, "This integration is no longer installed. Refresh Marketplace."))
    }

    fn edit_places(&self, f: impl FnOnce(&mut Vec<Value>)) -> (u16, Value) {
        let before = match self.config.read_settings() { SettingsRead::Ok(m) => m.get("skills").cloned(), SettingsRead::Problem(p) => return no(409, &p) };
        let mut places = before.as_ref().and_then(Value::as_array).cloned().unwrap_or_default();
        f(&mut places);
        match self.config.change_settings(&json!([{ "path": ["skills"], "value": places, "was": before.unwrap_or(Value::Null) }])) {
            SettingsChanged::Ok(_) => (200, json!({})),
            SettingsChanged::Err { status, message, .. } => no(status, &message),
        }
    }

    async fn skill_get(&self, id: &str) -> (u16, Value) {
        let (status, mut card) = self.skill_details(id).await;
        if status == 200 {
            if card["installed"] == true && let Ok(here) = self.skills_here() { here.switch(&mut card); }
            let words = about::skill(&card);
            about::update(&mut card);
            card["about"] = words;
        }
        (status, card)
    }

    async fn skill_details(&self, id: &str) -> (u16, Value) {
        // An older one of this computer's own is shared as it's opened; one another computer has
        // differently by its name stays here, and its page says which has which.
        let mut different = None;
        if self.files_on_this_box(id) && owned_skill_path(&self.home,&self.skills.skills_dir,&self.skills.skills_dir.join(id))
            && self.read_state().is_ok_and(|state| !state.skills.iter().any(|s| s.name == id) && removal_for(&state, id).is_none())
            && let own_skills::Adoption::Different(on) = self.adopt_legacy(id).await
        {
            different = Some(own_skills::different_words(id, &on));
        }
        let state = match self.read_state() { Ok(s) => s, Err(e) => return e };
        // A shared one this computer has its own, different, version of.
        if different.is_none() && state.skills.iter().any(|s| s.name == id) && self.files_on_this_box(id) {
            different = Some(format!("{} keeps its own {id}. Agents there use that one.", self.computer_name));
        }
        let skill = state.skills.iter().find(|x| x.name == id);
        // (By a name the catalog has too, the person's own is the one opened.)
        let listed = self.catalog.catalog().skills.into_iter().find(|x| x.id == id)
            .filter(|l| skill.map_or_else(
                || !self.not_removed(&state, stored_skills(&self.home, &self.skills.skills_dir, None)).iter().any(|f| f.id == id),
                |s| Self::is_listed(s, l),
            ));
        if skill.is_some() || listed.is_some() {
            let info = skill.cloned().unwrap_or_else(|| Self::offer_skill(listed.as_ref().unwrap()));
            let mut card = card_skill(&info, skill.map(|_| &state));
            let title = listed.as_ref().map(|l| l.title.clone()).unwrap_or_else(|| plain_title(opt(&card, "name").unwrap_or(id)));
            let summary = listed.as_ref().map(|l| l.summary.clone()).or_else(|| opt(&card, "description").map(str::to_owned));
            let mut actions = Vec::new();
            if let Some(sk) = skill {
                actions.push(remove_action(&title, SkillRemoval::Shared));
                if sk.source.is_some() { actions.push(json!({ "id": "update-preview", "title": "Check for Update" })); }
                if sk.source.is_none() && sk.origin != "catalog" { actions.push(json!({ "id": "edit", "title": "Edit", "form": edit_form(&title, &skill_text(sk)) })); }
            } else { actions.push(json!({ "id": "add", "title": "Install Skill" })); }
            card["title"] = json!(title);
            if listed.is_some() { card["origin"] = json!("catalog"); }
            if let Some(sum) = summary { card["summary"] = json!(sum); }
            card["category"] = json!(listed.as_ref().map_or(YOUR_SKILLS, |l| l.category.as_str()));
            card["files"] = json!(skill_md_first(&info.files));
            card["actions"] = Value::Array(actions);
            // (Anyone's: changed, it becomes the person's own copy.)
            if skill.is_some() && self.can_change(id) { card["changes"] = json!(true); }
            if let Some(words) = &different { card["status"] = json!({"words": words, "tone": "quiet"}); }
            if let Some(sk) = skill {
                if let Some(update) = self.skill_update(sk, listed.as_ref()) {
                    card["available"] = self.available_card(sk, &update);
                }
            } else if let Some(l) = &listed {
                let offered = Self::offer_skill(l);
                card["available"] = json!({ "version": l.version, "revision": skill_revision(&offered), "files": &offered.files });
            }
            return (200, card);
        }
        if let Some(rem) = removal_for(&state, id) && !self.installations.kept_own(&state).iter().any(|f| f.id == id) {
            return match &rem.builtin {
                Some(b) => (200, json!({ "id": b.id, "title": b.title, "summary": b.summary, "category": "Built In", "origin": "catalog", "installed": false, "available": builtin_available(b), "actions": [{ "id": "add", "title": "Install Skill" }] })),
                None => no(404, MISSING),
            };
        }
        let (builtins, folders) = self.discover_skills().await;
        if let Some(f) = folders.into_iter().find(|x| x.id == id) {
            let own = f.folder == self.skills.skills_dir.join(id);
            let source = own.then(|| self.skills.skill_sources().remove(id)).flatten();
            let mut actions = if owned_skill_path(&self.home, &self.skills.skills_dir, &f.folder) { vec![remove_action(&f.title, SkillRemoval::Computer(&self.computer_name))] } else { vec![] };
            if own && source.is_none() && !f.text.is_empty() { actions.push(json!({ "id": "edit", "title": "Edit", "form": edit_form(&f.title, &f.text) })); }
            let mut out = json!({
                "id": id, "title": plain_title(&f.title), "summary": f.summary, "category": YOUR_SKILLS,
                "origin": if own { "local" } else { "found" }, "location": f.folder.to_string_lossy(),
                "installed": true, "revision": folder_rev(&f.folder, &f.text), "actions": actions,
                "files": [skill_md_file(&f.text)],
            });
            if let Some(src) = source { out["source"] = src; }
            if own && self.can_change(id) { out["changes"] = json!(true); }
            if own { out["detail"] = json!(format!("Only on {}", self.computer_name)); }
            if let Some(words) = different { out["status"] = json!({"words": words, "tone": "quiet"}); }
            return (200, out);
        }
        if let Some(b) = builtins.into_iter().find(|x| x.skill.id == id) {
            let files: Vec<Value> = b.text.as_deref().map(skill_md_file).into_iter().collect();
            return (200, json!({ "id": b.skill.id, "title": b.skill.title, "summary": b.skill.summary, "category": YOUR_SKILLS, "origin": "found", "location": "Built in", "installed": true, "revision": builtin_rev(id), "files": files, "actions": [remove_action(&b.skill.title, SkillRemoval::Builtin)] }));
        }
        no(404, MISSING)
    }

    async fn skill_patch(&self, id: &str, body: &Value) -> (u16, Value) {
        let state = match self.read_state() { Ok(s) => s, Err(e) => return e };
        if let Some(mut skill) = state.skills.iter().find(|x| x.name == id).cloned() {
            if skill.source.is_some() || skill.origin == "catalog" { return no(409, "Edit a copy of this skill or install an updated version."); }
            let Some(edit) = written_skill(body, Some(id), &skill_text(&skill)) else { return no(400, "Give the skill a description and instructions."); };
            for f in &mut skill.files { if f.path == "SKILL.md" { *f = edit.files[0].clone(); } }
            return self.save("save-skill", json!({ "skill": skill, "was": body.get("was") }), &[]).await;
        }
        if self.skills.skill_sources().contains_key(id) { return no(409, &format!("{id} came from GitHub, so it isn’t edited here.")); }
        if self.files_on_this_box(id) { return no(409,"Open the skill again to bring it into your setup’s skill library before editing."); }
        no(404,MISSING)
    }

    async fn skill_enabled(&self, id: &str, on: bool) -> (u16, Value) {
        let state = match self.read_state() { Ok(state) => state, Err(e) => return e };
        if !state.skills.iter().any(|sk| sk.name == id)
            && !stored_skills(&self.home, &self.skills.skills_dir, None).iter().any(|f| f.id == id)
            && !engine_skill_offers(&self.skills.engine).await.iter().any(|b| b.skill.id == id)
        { return no(404, MISSING); }
        match self.config.read_settings() {
            SettingsRead::Problem(p) => no(409, &p),
            SettingsRead::Ok(m) => {
                let before = m.get("permissions").cloned();
                if before.as_ref().is_some_and(|p| !p.is_array()) { return no(409, "Permissions are set as something other than a list."); }
                let mut kept: Vec<Value> = before.as_ref().and_then(Value::as_array).cloned().unwrap_or_default().into_iter()
                    .filter(|r| !(opt(r, "action") == Some("skill") && opt(r, "resource") == Some(id) && opt(r, "effect").is_some_and(|e| !matches!(e, "allow" | "ask"))))
                    .collect();
                if !on { kept.push(json!({ "action": "skill", "resource": id, "effect": "deny" })); }
                match self.config.change_settings(&json!([{ "path": ["permissions"], "value": kept, "was": before.unwrap_or(Value::Null) }])) {
                    SettingsChanged::Ok(_) => (200, json!({ "enabled": on })),
                    SettingsChanged::Err { status, message, .. } => no(status, &message),
                }
            }
        }
    }

    async fn add_to_kuvo(&self, body: &Value) -> (u16, Value) {
        if !plain_store_root(&self.home, &self.skills.skills_dir) { return no(409, "Kuvo’s skills folder points outside its own directory."); }
        let Some(raw) = opt(body, "folder") else { return no(400, "Choose a skill folder from another coding agent on this computer."); };
        let Some(folder) = importable_skill(&self.home, &self.account_home, Path::new(raw)).await else {
            return no(400, "Choose a skill folder from another coding agent on this computer.");
        };
        let pkg = match local_skill(&folder) { Ok(p) => p, Err(e) => return no(e.status, &e.message) };
        let id = pkg.name.clone();
        let state = match self.read_state() { Ok(s) => s, Err(e) => return e };
        if state.skills.iter().any(|s| s.name == id) || std::fs::symlink_metadata(self.skills.skills_dir.join(&id)).is_ok()
            || stored_skills(&self.home, &self.skills.skills_dir, None).iter().any(|f| f.id == id)
            || self.catalog.catalog().skills.iter().any(|s| s.id == id)
            || engine_skill_offers(&self.skills.engine).await.iter().any(|s| s.skill.id == id)
        { return no(409, "A skill already uses that name."); }
        let skill = InstalledSkill { name: id.clone(), files: pkg.files, source: None, origin: "folder".into(), version: None };
        let (status, mut out) = self.save("save-skill", json!({ "skill": skill, "rejectTaken": true }), &[]).await;
        if status == 200 { out["id"] = json!(id); }
        (status, out)
    }

    async fn skill_delete(&self, id: &str, body: &Value) -> (u16, Value) {
        let state = match self.read_state() { Ok(s) => s, Err(e) => return e };
        if state.skills.iter().any(|x| x.name == id) {
            return self.save("remove-skill-everywhere", json!({ "id": id, "was": body.get("was"), "managed": true }), &[]).await;
        }
        let (builtins, folders) = self.discover_skills().await;
        let folder = if removal_for(&state, id).is_some() {
            // Only this computer's own copy can remain after shared removal.
            let Some(f) = self.installations.kept_own(&state).into_iter().find(|f| f.id == id) else { return no(404, MISSING) };
            Some(f)
        } else {
            folders.into_iter().find(|x| x.id == id)
        };
        if let Some(f) = folder {
            if !owned_skill_path(&self.home, &self.skills.skills_dir, &f.folder) { return no(409, "Project skills aren’t changed by Kuvo."); }
            if opt(body, "was") != Some(folder_rev(&f.folder, &f.text).as_str()) { return no(409, "The installed skill changed. Read it again first."); }
            let skills = self.skills.clone();
            return match tokio::task::spawn_blocking(move || skills.trash_own(&f.folder)).await {
                // (The list as it is now: it can have changed while the move waited for the lock.)
                Ok(Ok(())) => (200, json!({ "problems": self.installations.project_skills(None) })),
                Ok(Err(e)) => no(e.status, &e.message),
                Err(e) => no(502, &e.to_string()),
            };
        }
        if let Some(b) = builtins.into_iter().find(|x| x.skill.id == id) {
            if opt(body, "was") != Some(builtin_rev(id).as_str()) { return no(409, "The installed skill changed. Read it again first."); }
            return self.save("remove-skill-everywhere", json!({ "id": id, "builtin": b.skill }), &[]).await;
        }
        no(404, MISSING)
    }

    async fn skill_restore(&self, body: &Value) -> (u16, Value) {
        self.skills.clear_skill_trash(now_secs());
        let id = str_at(body, "id");
        if let Some(arch) = archived_skill(&self.skills.trash_dir, id) {
            if !owned_skill_path(&self.home, &self.skills.skills_dir, Path::new(&arch.folder)) { return no(409, "This skill was stored outside Kuvo’s skills folder. Kuvo can’t restore it there."); }
            let state = match self.read_state() { Ok(s) => s, Err(e) => return e };
            if state.skills.iter().any(|s| s.name == arch.name) || std::fs::symlink_metadata(&arch.folder).is_ok() {
                return no(409, "A skill already uses that folder.");
            }
            let removed = removal_for(&state, &arch.name).filter(|r| r.key == arch.key);
            // A shared removal used to take every folder by name. Only a marked
            // archive of a managed removal can supply files to the library.
            if arch.managed && !arch.key.is_empty() {
                let Some(managed) = removed.and_then(|r| r.managed.as_ref()) else {
                    return no(409, "This skill’s removal changed. Read it again first.");
                };
                let read = if managed.origin == "github" { crate::skills::store::github_archive } else { local_skill };
                // The trash ID can be reused after a move. Check its identity
                // under the same lock as the package read, before sending it.
                let files = {
                    let _guard = match self.skills.mutation_lock() {
                        Ok(guard) => guard,
                        Err(e) => return no(502, &e.to_string()),
                    };
                    let folder = self.skills.trash_dir.join(id);
                    if archived_skill(&self.skills.trash_dir, id).as_ref() != Some(&arch)
                        || !std::fs::symlink_metadata(folder.join(MARKETPLACE_SKILL)).is_ok_and(|m| kuvo_store::skills::real_file(&m))
                    {
                        return no(409, "This skill’s removal changed. Read it again first.");
                    }
                    match read(&folder) {
                        Ok(pkg) => pkg.files,
                        Err(e) => return no(e.status, &e.message),
                    }
                };
                return self.save("restore-skill", json!({ "id": arch.name, "key": arch.key, "files": files }), &[]).await;
            }
            if removed.is_some_and(|r| r.managed.is_none()) {
                // Undo a removal by name without sending any of the folder.
                return self.save("restore-skill", json!({ "id": arch.name, "key": arch.key }), &[]).await;
            }
        }
        match self.skills.restore_trashed(id).await {
            Ok(_) => {
                // (Its name may be a removed shared skill's: this computer's agents have it again.
                // The list is read under the lock, as it is now.)
                self.installations.project_skills(None);
                (200, json!({}))
            }
            Err((status, body)) => (status.as_u16(), body),
        }
    }
}

fn no(status: u16, msg: &str) -> (u16, Value) { (status, json!({ "message": msg })) }
fn same_files(a: &[SkillFile], b: &[SkillFile]) -> bool {
    let by_path = |files: &[SkillFile]| files.iter().map(|f| (f.path.clone(), f.sha256.clone())).collect::<std::collections::BTreeMap<_, _>>();
    by_path(a) == by_path(b)
}
fn opt<'a>(v: &'a Value, k: &str) -> Option<&'a str> { v.get(k).and_then(Value::as_str) }
fn str_at<'a>(v: &'a Value, k: &str) -> &'a str { opt(v, k).unwrap_or("") }
fn folder_rev(folder: &Path, text: &str) -> String { sha256_hex(serde_json::to_string(&json!([folder.to_string_lossy(), text])).unwrap_or_default().as_bytes()) }
fn builtin_rev(id: &str) -> String { sha256_hex(serde_json::to_string(&json!([id, "built-in"])).unwrap_or_default().as_bytes()) }
/// A skill's files as shown, its instructions (SKILL.md) first and the rest by path.
fn skill_md_first(files: &[SkillFile]) -> Vec<&SkillFile> {
    let mut shown: Vec<&SkillFile> = files.iter().collect();
    shown.sort_by(|a, b| (!a.path.eq_ignore_ascii_case("SKILL.md"), &a.path).cmp(&(!b.path.eq_ignore_ascii_case("SKILL.md"), &b.path)));
    shown
}
fn skill_md_file(text: &str) -> Value { json!({ "path": "SKILL.md", "data": STANDARD.encode(text.as_bytes()), "sha256": sha256_hex(text.as_bytes()) }) }
fn pair_refusal((st, v): (u16, Value)) -> Refusal { Refusal::json(StatusCode::from_u16(st).unwrap_or(StatusCode::BAD_GATEWAY), v) }

// Keep restore keys across updates. Computers that missed the removal
// still need the key to save their edits and show conflicts in Recently Deleted.
/// A skill that lost where it's from (an older version handed it on without) gets it back from
/// `skill`, the same files that still say so. Whether it did.
fn link_again(old: &mut InstalledSkill, skill: &InstalledSkill) -> bool {
    let lost = lost_its_source(old) && skill.source.is_some() && old.files == skill.files;
    if lost { *old = skill.clone(); }
    lost
}

/// Kept as a folder's skill: one of the person's, or one from GitHub that lost where it's from.
pub(super) fn lost_its_source(skill: &InstalledSkill) -> bool {
    skill.origin == "folder" && skill.source.is_none()
}

fn install_skill(state: &mut Installations, skill: InstalledSkill) {
    if let Some(rems) = &mut state.removed_skills {
        rems.retain(|r| r.name != skill.name || r.restored == Some(true));
    }
    state.skills.push(skill);
}

// The package revision identifies bytes on disk. A delete also has to
// identify this installation, even when Restore brought back identical bytes.
fn installation_revision(state: &Installations, skill: &InstalledSkill) -> String {
    let revision = skill_revision(skill);
    match state.removed_skills.iter().flat_map(|list| list.iter().rev()).find(|r| r.name == skill.name && r.restored == Some(true)) {
        Some(r) => sha256_hex(format!("{revision}:{}", r.key).as_bytes()),
        None => revision,
    }
}

fn card_skill(skill: &InstalledSkill, installed: Option<&Installations>) -> Value {
    let about = skill_about(&skill_text(skill));
    let revision = installed.map_or_else(|| skill_revision(skill), |state| installation_revision(state, skill));
    let mut v = json!({ "id": skill.name, "origin": skill.origin, "revision": revision, "installed": installed.is_some() });
    if let Some(n) = about.name { v["name"] = json!(n); }
    if let Some(d) = about.description { v["description"] = json!(d); }
    if let Some(ver) = &skill.version { v["version"] = json!(ver); }
    if let Some(s) = &skill.source { v["source"] = json!(s); }
    v
}

/// How long a deleted skill can still be restored.
fn days_left(seconds: i64) -> String {
    match (seconds + 86_399) / 86_400 {
        ..=1 => "Last day".into(),
        days => format!("{days} days left"),
    }
}

fn skill_text(skill: &InstalledSkill) -> String {
    skill.files.iter().find(|f| f.path == "SKILL.md")
        .and_then(|f| STANDARD.decode(&f.data).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// The GitHub check's request for an installed skill's source, at `r#ref` or the source's own.
fn github_source_body(source: &crate::skills::store::SkillSource, r#ref: Option<&str>) -> Value {
    let mut given = json!({ "repository": source.repository, "path": source.path });
    if let Some(r#ref) = r#ref.or(source.r#ref.as_deref()) {
        given["ref"] = json!(r#ref);
    }
    given
}

/// Whether two skills say the same: the same files, their `SKILL.md`s compared by what they say, as
/// a name in quotes is the same name.
fn says_the_same(one: &[SkillFile], other: &[SkillFile]) -> bool {
    fn files(files: &[SkillFile]) -> std::collections::BTreeMap<&str, String> {
        files.iter().map(|f| (f.path.as_str(), if f.path == "SKILL.md" { skill_file_text(f).map(|t| said(&t)) } else { None }.unwrap_or_else(|| f.data.clone()))).collect()
    }
    files(one) == files(other)
}

/// A `SKILL.md`'s name and description as they're read, over the rest as it's written.
fn said(text: &str) -> String {
    let (about, text) = (skill_about(text), text.replace("\r\n", "\n"));
    let mut lines = text.trim().lines();
    let mut rest = Vec::new();
    if text.trim_start().starts_with("---") {
        let mut skipped = false;
        for line in lines.by_ref().skip(1).take_while(|line| line.trim() != "---") {
            if !line.starts_with(' ') { skipped = line.split_once(':').is_some_and(|(key, _)| matches!(key.trim(), "name" | "description")); }
            if !skipped && !line.trim().is_empty() { rest.push(line.trim_end()); }
        }
    }
    let body: Vec<&str> = lines.map(str::trim_end).collect();
    format!("{:?}\n{:?}\n{}\n---\n{}", about.name, about.description, rest.join("\n"), body.join("\n").trim())
}

fn skill_file_text(file: &SkillFile) -> Option<String> {
    STANDARD.decode(&file.data).ok().and_then(|bytes| String::from_utf8(bytes).ok())
}

/// The files an update adds, changes or removes (`SKILL.md` first), each with its unified diff
/// where it's text.
fn skill_changes(before: &[SkillFile], after: &[SkillFile]) -> Vec<Value> {
    let old: HashMap<&str, &SkillFile> = before.iter().map(|f| (f.path.as_str(), f)).collect();
    let new: HashMap<&str, &SkillFile> = after.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut paths: Vec<&str> = after.iter().map(|f| f.path.as_str()).collect();
    for file in before {
        if !new.contains_key(file.path.as_str()) { paths.push(file.path.as_str()); }
    }
    paths.sort_by(|a, b| (!a.eq_ignore_ascii_case("SKILL.md"), *a).cmp(&(!b.eq_ignore_ascii_case("SKILL.md"), *b)));
    paths.dedup();
    let mut changes = Vec::new();
    for path in paths {
        let (was, now) = (old.get(path).copied(), new.get(path).copied());
        if let (Some(a), Some(b)) = (was, now) && a.data == b.data && a.sha256 == b.sha256 { continue; }
        let (before_text, after_text) = (was.and_then(skill_file_text), now.and_then(skill_file_text));
        let status = match (was, now) { (None, _) => "added", (_, None) => "deleted", _ => "modified" };
        let change = if before_text.is_some() || after_text.is_some() {
            let mut change = kuvo_agents::file_change::file_change(path, before_text.as_deref(), after_text.as_deref());
            if let Some(obj) = change.as_object_mut() {
                let file = obj.remove("file").unwrap_or_else(|| json!(path));
                obj.insert("path".into(), file);
                obj.insert("status".into(), json!(status));
            }
            change
        } else {
            json!({ "path": path, "status": status })
        };
        changes.push(change);
    }
    changes
}

/// What a `SKILL.md` sets besides its name and when it's used, line by line.
fn other_settings(document: &str) -> Vec<String> {
    let mut others = Vec::new();
    let norm = document.replace("\r\n", "\n");
    if let Some(rest) = norm.strip_prefix("---\n") && let Some(end) = rest.find("\n---") {
        let mut skip = false;
        for line in rest[..end].lines() {
            if line.starts_with("name:") || line.starts_with("description:") { skip = true; continue; }
            if skip && line.starts_with(char::is_whitespace) { continue; }
            skip = false;
            if !line.is_empty() { others.push(line.to_owned()); }
        }
    }
    others
}

pub fn skill_document(name: &str, description: &str, body: &str, existing: &str) -> String {
    let others = other_settings(existing);
    let extra = if others.is_empty() { String::new() } else { format!("{}\n", others.join("\n")) };
    format!("---\nname: {}\ndescription: {}\n{extra}---\n\n{}\n", serde_json::to_string(name).unwrap_or_default(), serde_json::to_string(description.trim()).unwrap_or_default(), body.trim())
}

fn strip_frontmatter(md: &str) -> String {
    let norm = md.replace("\r\n", "\n");
    norm.strip_prefix("---\n").and_then(|r| r.find("\n---").map(|e| r[e + 4..].trim().to_owned())).unwrap_or_else(|| norm.trim().to_owned())
}

fn written_skill(body: &Value, name: Option<&str>, existing: &str) -> Option<InstalledSkill> {
    let desc = opt(body, "description").filter(|s| !s.trim().is_empty())?;
    let instr = opt(body, "instructions")?;
    let resolved = name.map(str::to_owned).unwrap_or_else(|| skill_name(str_at(body, "name")));
    if !is_item_id(&resolved) { return None; }
    let doc = skill_document(&resolved, desc, instr, existing);
    let b = doc.as_bytes();
    (b.len() <= 64 * 1024).then(|| InstalledSkill {
        name: resolved, source: None, origin: "created".into(), version: None,
        files: vec![SkillFile { path: "SKILL.md".into(), data: STANDARD.encode(b), sha256: sha256_hex(b) }],
    })
}

fn field(id: &str, title: &str, line: &str, extra: Value, val: Option<String>) -> Value {
    let mut v = json!({ "id": id, "title": title, "kind": "lines", "line": line });
    if let (Some(dst), Some(src)) = (v.as_object_mut(), extra.as_object()) {
        for (k, x) in src { dst.insert(k.clone(), x.clone()); }
        if let Some(val) = val { dst.insert("value".into(), json!(val)); }
    }
    v
}
fn use_when(v: Option<String>) -> Value { field("description", "Use it when", "The agent reads this to decide when the skill is needed, and loads the instructions only then.", json!({ "placeholder": "Writing release notes from the commits since the last tag" }), v) }
fn instr_field(v: Option<String>) -> Value { field("instructions", "Instructions", "Markdown. Mention any other files in the skill so the agent knows to use them.", json!({ "mono": true }), v) }
fn edit_form(title: &str, md: &str) -> Value { json!({ "title": format!("Edit {title}"), "submit": "Save", "fields": [use_when(Some(skill_about(md).description.unwrap_or_default())), instr_field(Some(strip_frontmatter(md)))] }) }
fn create_form() -> Value { json!({ "title": "New Skill", "submit": "Create Skill", "fields": [{ "id": "name", "title": "Name", "placeholder": "release-notes" }, use_when(None), instr_field(None)] }) }
fn preview_form() -> Value { json!({ "title": "Add a Skill", "submit": "Preview", "fields": [{ "id": "from", "title": "GitHub link or folder", "placeholder": "https://github.com/owner/repository/tree/main/skill" }] }) }
enum SkillRemoval<'a> {
    Computer(&'a str),
    Shared,
    Builtin,
}

fn remove_action(title: &str, removal: SkillRemoval<'_>) -> Value {
    let title = plain_title(title);
    let (scope, body) = match removal {
        SkillRemoval::Computer(name) => ("computer", format!("No agent on {name} uses it any more.")),
        SkillRemoval::Shared => ("all", "No agent uses it any more, on any computer. You can restore it for 30 days.".into()),
        SkillRemoval::Builtin => ("all", "No agent uses it any more, on any computer. You can add it again from Browse.".into()),
    };
    json!({ "id": "remove", "title": "Remove", "style": "destructive", "confirm": { "scope": scope, "title": format!("Remove {title}?"), "button": "Remove", "body": body } })
}
fn plural(n: usize, w: &str) -> String { format!("{n} {w}{}", if n == 1 { "" } else { "s" }) }

/// The page's areas from a list not confirmed with the main computer: their lines say so, the
/// Added count isn't given (it may not be final), an empty list isn't said to be empty, and adding
/// waits for the main (the buttons stay, off).
fn unconfirmed_areas(answer: &mut Value, list: &list_state::ListState) {
    for area in answer["areas"].as_array_mut().into_iter().flatten() {
        let what = match area["id"].as_str() { Some("apps") => "integrations", Some("skills") => "skills", _ => continue };
        if let Some(line) = list.line(what) {
            area["line"] = json!(line);
            area["empty"] = json!(line);
        }
        for filter in area["filters"].as_array_mut().into_iter().flatten() {
            if filter["id"] == "added" { filter.as_object_mut().map(|f| f.remove("count")); }
        }
        if let Some(area) = area.as_object_mut() { area.remove("filteredLine"); area.remove("filteredCount"); }
        for action in area["actions"].as_array_mut().into_iter().flatten() {
            action["enabled"] = json!(false);
        }
    }
}

/// One notice for a check's new skill updates: how many, and their names.
fn skill_updates_notice(names: &[String]) -> SkillUpdatesNotice {
    let title = if names.len() == 1 { "Update for 1 skill".to_owned() } else { format!("Updates for {} skills", names.len()) };
    let titles: Vec<String> = names.iter().map(|name| plain_title(name)).collect();
    let body = own_skills::listed(&titles);
    SkillUpdatesNotice { title, body, names: names.to_vec() }
}

/// Bots, where what's known of their catalog can be said. With nothing to list while it's being
/// checked, no area: the check may bring some, and every app draws a missing area as loading.
/// With none known and the last check failed, `here.problem` says why, and `empty` too, for an app
/// that only reads that. Bots already known are listed throughout.
fn bots_area(agents: Vec<Value>, query: &HashMap<String, String>, check: CatalogCheck) -> Option<Value> {
    let none_known = agents.is_empty();
    let mut area = build_area("agents", "Bots", agents, query, json!([]));
    let nothing_listed = area["items"].as_array().is_none_or(Vec::is_empty);
    match check {
        CatalogCheck::Checking if nothing_listed => return None,
        CatalogCheck::Failed if none_known => {
            area["empty"] = json!(DOWNLOAD_FAILED);
            area["here"] = json!({ "problem": DOWNLOAD_FAILED });
        }
        _ => {}
    }
    Some(area)
}

fn build_area(id: &str, title: &str, items: Vec<Value>, query: &HashMap<String, String>, actions: Value) -> Value {
    let mut titles = Vec::new();
    for item in &items {
        let c = str_at(item, "category");
        if !(id == "apps" && c.is_empty()) && !titles.iter().any(|t| t == c) { titles.push(c.to_owned()); }
    }
    if let Some(mine) = match id { "skills" => Some(YOUR_SKILLS), _ => None }
        && let Some(pos) = titles.iter().position(|t| t == mine)
    {
        let m = titles.remove(pos);
        titles.insert(0, m);
    }
    let added_filter = id == "apps" && query.get("added").is_some_and(|v| matches!(v.as_str(), "true" | "1"));
    // Not Signed In (#5571): an integration still to sign in on some computer, as its row offers.
    let missing_filter = id == "apps" && query.get("missing").is_some_and(|v| matches!(v.as_str(), "true" | "1"));
    let missing = |i: &Value| i["signedIn"]["missing"].as_u64().is_some_and(|n| n > 0);
    let shown = |i: &Value| (!added_filter || i["added"] == true) && (!missing_filter || missing(i));
    let categories: Vec<Value> = titles.iter().map(|t| json!({ "title": t, "count": items.iter().filter(|i| opt(i, "category") == Some(t.as_str()) && shown(i)).count() })).collect();
    let search = query.get("q").map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
    let (cat_f, orig_f, total) = (query.get("category").filter(|s| !s.is_empty()), query.get("origin").filter(|s| !s.is_empty()), items.len());
    let added_count = items.iter().filter(|i| i["added"] == true).count();
    let missing_count = items.iter().filter(|i| missing(i)).count();
    let results: Vec<Value> = items.into_iter().filter(|i| {
        cat_f.is_none_or(|c| opt(i, "category") == Some(c.as_str()))
            && shown(i)
            && (id == "agents" || orig_f.is_none_or(|o| {
                if id == "apps" && o == "added" { i["added"] == true } else { (o == "kuvo") == (opt(i, "origin") == Some("catalog")) }
            }))
            && (search.is_empty() || format!("{}\n{}", str_at(i, "title"), str_at(i, "summary")).to_ascii_lowercase().contains(&search))
    }).collect();
    let line = match id { "apps" => "Tools your agents can use across your computers.", "agents" => "Ready-made bots, with their instructions, skills and the apps they need.", "skills" => "Instructions that teach an agent a task.", _ => "" };
    let mut out = json!({
        "id": id, "title": title, "line": line, "count": total, "categories": categories, "items": results,
        "actions": actions, "empty": if id == "agents" && total == 0 { "No ready-made bots yet." } else if search.is_empty() { "There’s nothing here yet." } else if id == "agents" { "No bots match your search." } else { "No items match your search." },
    });
    if cat_f.is_some() || added_filter || missing_filter {
        let count = results.len();
        let noun = match id { "apps" => "integration", "agents" => "bot", _ => "skill" };
        let added = if added_filter { "added " } else { "" };
        let mut words = format!("{count} {added}{noun}{}", if count == 1 { "" } else { "s" });
        if missing_filter { words.push_str(" not signed in everywhere"); }
        if let Some(category) = cat_f { words.push_str(&format!(" in {category}")); }
        out["filteredCount"] = json!(count);
        out["filteredLine"] = json!(words);
    }
    if id == "apps" {
        let mut filters = vec![json!({ "id": "added", "title": "Added", "count": added_count })];
        // (Gone once nothing's missing, unless it's on: it stays to be turned off.)
        if missing_count > 0 || missing_filter { filters.push(json!({ "id": "not-signed-in", "title": "Not Signed In", "count": missing_count })); }
        out["filters"] = json!(filters);
    }
    else if id != "agents" { out["filters"] = json!([{ "id": "kuvo", "title": "Kuvo" }, { "id": "yours", "title": "Yours" }]); }
    out
}

fn random_uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!("{}-{}-{}-{}-{}", hex::encode(&b[0..4]), hex::encode(&b[4..6]), hex::encode(&b[6..8]), hex::encode(&b[8..10]), hex::encode(&b[10..16]))
}

fn parse_query(path: &str) -> HashMap<String, String> {
    path.split_once('?').map_or_else(HashMap::new, |(_, q)| form_urlencoded::parse(q.as_bytes()).into_owned().collect())
}
fn parse_body(bytes: &[u8]) -> Value { serde_json::from_slice::<Value>(bytes).ok().filter(Value::is_object).unwrap_or_else(|| json!({})) }
fn reply<R: kuvo_protocol::JsonStatus<200> + kuvo_protocol::RouteSpec>(pair: (u16, Value)) -> Result<RouteReply<R>, Refusal> {
    if pair.0 == 200 { Ok(RouteReply::json_as_kept::<200>(pair.1)) } else { Err(pair_refusal(pair)) }
}
fn conn_pair(e: ConnectionError) -> (u16, Value) {
    let mut value = json!({ "message": e.message });
    if let Some(reason) = e.reason { value["reason"] = json!(reason); }
    (e.status, value)
}
fn decode_id(raw: Option<&str>, folder: bool) -> Result<String, (u16, Value)> {
    let id = decode_uri_component(raw.unwrap_or("")).ok_or_else(|| no(400, "That item name isn’t valid."))?;
    if if folder { is_skill_folder(&id) } else { is_item_id(&id) } { Ok(id) } else { Err((404, json!({}))) }
}
fn builtin_available(skill: &BuiltinSkill) -> Value {
    json!({ "version": "built-in", "revision": sha256_hex(serde_json::to_string(skill).unwrap_or_default().as_bytes()), "files": [] })
}

macro_rules! reg {
    ($routes:expr, $svc:expr, $spec:ty, |$s:ident, $q:ident, $b:ident| $body:expr) => {{
        let s = $svc.clone();
        $routes.register::<$spec, _, _>(Access::DesktopOrPaired, move |call| {
            let ($s, $q, $b) = (s.clone(), parse_query(&call.request.path), parse_body(&call.request.body));
            async move { reply($body) }
        });
    }};
    ($routes:expr, $svc:expr, $spec:ty, id($folder:expr), |$s:ident, $id:ident, $q:ident, $b:ident| $body:expr) => {{
        let s = $svc.clone();
        $routes.register::<$spec, _, _>(Access::DesktopOrPaired, move |call| {
            let ($s, raw, $q, $b) = (s.clone(), call.param("id").map(str::to_owned), parse_query(&call.request.path), parse_body(&call.request.body));
            async move { reply(match decode_id(raw.as_deref(), $folder) { Err(e) => e, Ok($id) => $body }) }
        });
    }};
    ($routes:expr, $svc:expr, $spec:ty, app, |$s:ident, $app:ident, $q:ident, $b:ident| $body:expr) => {{
        reg!($routes, $svc, $spec, id(false), |$s, id, $q, $b| { match $s.require_app(&id) { Err(e) => e, Ok($app) => $body } });
    }};
}

pub fn register(routes: &mut Registry, svc: Arc<MarketplaceService>) {
    reg!(routes, svc, get_kuvo_marketplace_skill_import::Spec, |s, _q, _b| s.skill_import_scan().await);
    reg!(routes, svc, post_kuvo_marketplace_skill_import::Spec, |s, _q, b| s.skill_import_apply(&b).await);
    reg!(routes, svc, get_kuvo_marketplace::Spec, |s, q, _b| s.catalog_view(&q).await);
    reg!(routes, svc, post_kuvo_marketplace_refresh::Spec, |s, _q, _b| match s.catalog.refresh().await {
        Ok(refreshed) => (200, json!({ "refreshed": refreshed })),
        Err(_) => (200, json!({ "refreshed": false, "message": NOT_REFRESHED })),
    });
    let chats = svc.clone();
    routes.register::<post_kuvo_marketplace_skill_chat::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let service = chats.clone();
        async move { reply(service.skill_chat(&call.dispatcher(), &call.request, &parse_body(&call.request.body)).await) }
    });
    let looks = svc.clone();
    routes.register::<post_kuvo_marketplace_look::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let service = looks.clone();
        async move { reply(service.look(&call.request, &parse_body(&call.request.body)).await) }
    });
    reg!(routes, svc, post_kuvo_marketplace_look_stop::Spec, |s, _q, b| {
        s.waits.done(str_at(&b, "text").trim());
        (200, json!({}))
    });
    reg!(routes, svc, post_kuvo_marketplace_look_add::Spec, |s, _q, b| s.look_add(&b).await);
    {
        let s = svc.clone();
        routes.register::<get_kuvo_marketplace_makers_id::Spec, _, _>(Access::DesktopOrPaired, move |call| {
            let (s, raw) = (s.clone(), call.param("id").map(str::to_owned));
            async move {
                let owner = decode_id(raw.as_deref(), true).map_err(pair_refusal)?;
                let (mime, bytes) = s.skill_library.picture(&owner).await.map_err(SkillFailure::into_refusal)?;
                Ok(RouteReply::bytes::<200>(mime, bytes))
            }
        });
    }
    let _ = svc.connections.vault.integrations.set(Arc::downgrade(&svc));
    let custom = svc.clone();
    routes.register::<post_kuvo_marketplace_apps_custom::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let service = custom.clone();
        async move { reply(service.custom(&call.request, &parse_body(&call.request.body)).await) }
    });
    {
        let s = svc.clone();
        routes.register::<get_kuvo_marketplace_apps_id_logo::Spec, _, _>(Access::DesktopOrPaired, move |call| {
            let (s, raw) = (s.clone(), call.param("id").map(str::to_owned));
            async move {
                let id = decode_id(raw.as_deref(), false).map_err(pair_refusal)?;
                if let Ok(app) = s.require_app(&id) {
                    if app.logo.is_some() {
                        let (mime, bytes) = s.connections.custom_logo(&app).await.map_err(|e| pair_refusal(conn_pair(e)))?;
                        return Ok(RouteReply::bytes::<200>(mime, bytes));
                    }
                }
                let logo = s.catalog.offered_apps().into_iter().find(|a| a.id == id).and_then(|a| a.logo).ok_or_else(|| pair_refusal((404, json!({}))))?;
                let bytes = STANDARD.decode(&logo).map_err(|_| pair_refusal((404, json!({}))))?;
                Ok(RouteReply::bytes::<200>("image/png", bytes))
            }
        });
    }
    {
        let s = svc.clone();
        routes.register::<get_kuvo_marketplace_apps_id::Spec, _, _>(Access::DesktopOrPaired, move |call| {
            let (s, raw, query) = (s.clone(), call.param("id").map(str::to_owned), parse_query(&call.request.path));
            async move {
                let id = decode_uri_component(raw.as_deref().unwrap_or("")).ok_or_else(|| pair_refusal(no(400, "That item name isn’t valid.")))?;
                if custom::local_id(&id).is_some() {
                    return reply(s.integration_cards().await.into_iter().find(|card| card["id"] == id)
                        .map_or_else(|| no(404, MISSING), |mut card| { card["about"] = about::integration(&card); (200, card) }));
                }
                if !is_item_id(&id) { return reply((404, json!({}))); }
                // (As the page reads it: this computer's own copy, and whether it's confirmed.)
                s.wait_for_setup().await;
                let (st, list) = s.settled_list().await.map_err(pair_refusal)?;
                let inst = st.apps.iter().find(|a| a.id == id);
                let Some((a, listed)) = inst.cloned().map(|a| (a, None)).or_else(|| s.listed_app(&id).map(|(a, digest)| (a, Some(digest)))) else {
                    return reply(match list.not_known() {
                        Some(known) => (503, json!({"message": known["words"]})),
                        None => no(404, "This integration is no longer installed. Refresh Marketplace."),
                    });
                };
                if inst.is_some() { return reply((200, s.installed_card(&a, query.get("computer").map(String::as_str), None).await)); }
                let mut card = s.app_card(&a, false, true, listed.as_deref()).await;
                // (Not in a list that isn't confirmed: it may be added elsewhere, so it's said and
                // adding waits for the main.)
                if let Some(status) = list.not_known() {
                    card["status"] = status;
                    for action in card["actions"].as_array_mut().into_iter().flatten() { action["enabled"] = json!(false); }
                    card["readAgainIn"] = json!(list.read_again_in());
                }
                card["about"] = about::integration(&card);
                reply((200, card))
            }
        });
    }
    reg!(routes, svc, post_kuvo_marketplace_apps_id_add::Spec, id(false), |s, id, _q, b| {
        s.refresh_installations().await.map_err(pair_refusal)?;
        match s.read_state() {
        Err(e) => e,
        Ok(st) => match st.apps.iter().find(|a| a.id == id).cloned().map(|a| (a, None)).or_else(|| s.listed_app(&id).map(|(a, digest)| (a, Some(digest)))) {
            // Added already (the main's list, or this computer's where the main is away): opened
            // as it is, never added or signed in again.
            // (A decision about its duplicates is still carried out.)
            // Not as it was shown: said, with what it is now, and nothing is added.
            Some((a, Some(digest))) if !as_shown(&b, &digest) =>
                (409, json!({ "message": APP_CHANGED, "app": s.app_card(&a, false, true, Some(&digest)).await })),
            Some((a, None)) if !s.installations.removed_here(&a) && b.get("duplicateAction").is_none() =>
                (200, json!({"id": a.id, "installed": true, "alreadyAdded": true})),
            // Local removal leaves the installation and its approval intact.
            Some((a, _)) if a.vault_header.is_some() && s.installations.removed_here(&a) && b.get("duplicateAction").is_none() =>
                s.connections.enable_here(&a).await.map_or_else(conn_pair, |problems| (200, json!({"id":a.id,"installed":true,"problems":problems}))),
            Some((a, _)) => {
                let result = s.add_catalog_app(&a, &b).await;
                if result.0 == 200 && a.auth == "open" {
                    if let Ok(kept) = s.require_app(&a.id) {
                        if let Err(e) = s.connections.enable_here(&kept).await { return reply(conn_pair(e)); }
                    }
                }
                result
            },
            None => no(404, MISSING),
        },
    }});
    {
        let s = svc.clone();
        routes.register::<delete_kuvo_marketplace_apps_id::Spec, _, _>(Access::DesktopOrPaired, move |call| {
            let (s, raw, body) = (s.clone(), call.param("id").map(str::to_owned), call.request.body.clone());
            async move {
                let b: Value = if body.is_empty() { json!({}) } else {
                    serde_json::from_slice(&body).map_err(|_| pair_refusal(no(400, "Choose where to remove the integration.")))?
                };
                if !b.is_object() || b.get("scope").is_some_and(|v| !matches!(v.as_str(), Some("here" | "all"))) {
                    return Err(pair_refusal(no(400, "Choose where to remove the integration.")));
                }
                let id = decode_uri_component(raw.as_deref().unwrap_or("")).ok_or_else(|| pair_refusal(no(400, "That item name isn’t valid.")))?;
                if let Some((computer, server)) = custom::local_id(&id) {
                    return reply(s.local_on(computer, "remove-local", json!({"server":server})).await);
                }
                if !is_item_id(&id) { return reply((404, json!({}))); }
                // Never decide a shared removal from a member's possibly stale list.
                reply(s.remove_app_scope(&id, opt(&b, "scope").unwrap_or("all")).await)
            }
        });
    }
    {
        let s = svc.clone();
        routes.register::<post_kuvo_marketplace_apps_id_connect::Spec, _, _>(Access::DesktopOrPaired, move |call| {
            let (s, raw, b) = (s.clone(), call.param("id").map(str::to_owned), parse_body(&call.request.body));
            async move {
                let id = decode_id(raw.as_deref(), false).map_err(pair_refusal)?;
                s.refresh_installations().await.map_err(pair_refusal)?;
                let app = s.require_app(&id).map_err(pair_refusal)?;
                if let Some(key) = opt(&b, "computer") {
                    let selected = s.peers.computers(&s.computer_name).into_iter().find(|c| c.key == key);
                    if !selected.as_ref().is_some_and(|c| c.here) {
                        let words = match selected {
                            Some(c) => format!("Send the sign-in request to {}.", c.name),
                            None => "The selected computer is no longer in your setup.".into(),
                        };
                        return Err(pair_refusal(no(409, &words)));
                    }
                }
                if app.auth == "oauth" {
                    let started = s.connections.start_sign_in(&app).await.map_err(|e| pair_refusal(conn_pair(e)))?;
                    return Ok(RouteReply::json_as_kept::<202>(started));
                }
                if app.auth == "token" { s.connections.connect_token(&app, str_at(&b, "token")).await.map_err(|e| pair_refusal(conn_pair(e)))?; }
                Ok(RouteReply::json_as_kept::<200>(json!({ "connection": s.connections.connection_state(&app).await, "problems": s.connections.project_apps(None).await })))
            }
        });
    }
    reg!(routes, svc, post_kuvo_marketplace_apps_id_disconnect::Spec, app, |s, app, _q, _b| match s.connections.disconnect(&app).await {
        Err(e) => conn_pair(e),
        Ok(()) => (200, json!({ "connection": s.connections.connection_state(&app).await, "problems": s.connections.project_apps(None).await })),
    });
    reg!(routes, svc, post_kuvo_marketplace_apps_id_remove::Spec, id(false), |s, id, _q, b| s.remove_app_scope(&id, str_at(&b,"scope")).await);
    reg!(routes, svc, post_kuvo_marketplace_apps_id_rename::Spec, id(false), |s, id, _q, b| s.rename_app(&id, &b).await);
    reg!(routes, svc, post_kuvo_marketplace_apps_id_sign_in::Spec, app, |s, app, _q, b| s.checklist_sign_in(&app, &b).await);
    reg!(routes, svc, post_kuvo_marketplace_apps_id_sign_in_again::Spec, app, |s, app, _q, b| s.checklist_sign_in(&app, &b).await);
    reg!(routes, svc, post_kuvo_marketplace_apps_id_try_again::Spec, app, |s, app, _q, b| s.checklist_sign_in(&app, &b).await);
    reg!(routes, svc, post_kuvo_marketplace_apps_id_sign_out::Spec, app, |s, app, _q, b| s.sign_out_on(&app, str_at(&b, "computer")).await);
    let s = svc.clone();
    routes.register::<get_kuvo_marketplace_turned_events::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let told = s.clone().follow_turned();
        async move {
            Ok(RouteReply::ndjson::<200>(told.take_until(call.cancel.cancelled_owned())
                .map(|line| serde_json::from_value(line).map_err(std::io::Error::other).and_then(kuvo_server::JsonLine::new))))
        }
    });
    let s = svc.clone();
    routes.register::<post_kuvo_marketplace_apps_id_turn_off::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let (s, id, body) = (s.clone(), call.param("id").map(str::to_owned), parse_body(&call.request.body));
        async move { reply(s.turn_named(id.as_deref(), &body, false).await) }
    });
    let s = svc.clone();
    routes.register::<post_kuvo_marketplace_apps_id_turn_on::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let (s, id, body) = (s.clone(), call.param("id").map(str::to_owned), parse_body(&call.request.body));
        async move { reply(s.turn_named(id.as_deref(), &body, true).await) }
    });
    reg!(routes, svc, post_kuvo_marketplace_apps_id_save_token::Spec, app, |s, app, _q, b| s.save_token(&app, &b).await);
    // COMPAT(2027-03-11): (Reminders are gone (#5571); an app from before may still dismiss one: there's nothing to.)
    // Goes when all supported peers, clients and rollback releases use the replacement.
    reg!(routes, svc, post_kuvo_marketplace_reminders_later::Spec, |_s, _q, _b| (200, json!({"dismissed":true})));
    reg!(routes, svc, get_kuvo_marketplace_apps_id_duplicates::Spec, app, |s, app, _q, _b| s.duplicate_view(&app).await);
    reg!(routes, svc, get_kuvo_marketplace_apps_id_connections::Spec, app, |s, app, _q, _b| s.fleet_connections(&app).await);
    reg!(routes, svc, get_kuvo_marketplace_tokens::Spec, |s, _q, _b| s.kept_tokens().await);
    reg!(routes, svc, post_kuvo_marketplace_apps_id_sign_in_all::Spec, app, |s, app, _q, b| s.sign_in_all(&app, &b).await);
    reg!(routes, svc, get_kuvo_marketplace_apps_id_status::Spec, app, |s, app, q, _b| s.callback_status(&app, q.get("attempt").map(String::as_str).unwrap_or("")).await);
    reg!(routes, svc, post_kuvo_marketplace_apps_id_cancel::Spec, app, |s, app, _q, b| s.callback_cancel(&app, str_at(&b, "attempt")).await);
    reg!(routes, svc, post_kuvo_marketplace_apps_id_finish::Spec, app, |s, app, _q, b| s.callback_finish(&app, str_at(&b, "attempt"), str_at(&b, "address")).await);
    reg!(routes, svc, get_kuvo_marketplace_agents_id::Spec, id(false), |s, id, _q, _b| match s.catalog.offered_agents().into_iter().find(|a| a.id == id) {
        None => no(404, MISSING),
        Some(agent) => {
            let mut val = serde_json::to_value(&agent).unwrap_or_default();
            let mut labels = json!({
                "computer": "Runs on", "model": "Account and model", "routine": "Enable scheduled routines",
                "name": "Name", "apps": "Needed apps", "routines": "Routines", "off": "Routines stay off until you turn them on.",
            });
            if !agent.skills.is_empty() { labels["skills"] = json!(format!("Includes {}: {}", plural(agent.skills.len(), "skill"), agent.skills.join(", "))); }
            val["bots"] = json!(s.all_agent_bots().remove(&id).unwrap_or_default());
            val["actions"] = json!([{ "id": "add", "title": "Add Bot" }]);
            val["computers"] = Value::Array(s.computers_json());
            val["digest"] = json!(agent.digest);
            val["labels"] = labels;
            (200, val)
        }
    });
    reg!(routes, svc, get_kuvo_marketplace_agents_id_options::Spec, id(false), |s, id, q, _b| match s.catalog.offered_agents().into_iter().find(|a| a.id == id) {
        None => no(404, MISSING),
        Some(agent) => {
            let comps = s.peers.computers(&s.computer_name);
            let Some(comp) = comps.iter().find(|c| c.key == q.get("computer").map(String::as_str).unwrap_or("")) else { return reply(no(400, "Choose a computer in your setup.")); };
            let (st, mut val) = if comp.here { (200, s.agent_options(&agent).await) }
                else { s.peers.forward(&comp.key, PeerAct { method: "GET".into(), item: format!("options/{id}"), body: json!({}) }).await };
            if st == 200 && let Some(missing) = val.get_mut("missing").and_then(Value::as_array_mut) {
                let n = missing.len();
                for a in missing.iter_mut() {
                    a["connect"] = Value::Bool(comp.here);
                    a["words"] = json!(if comp.here { "Not connected".into() } else { format!("Connect it on {} first", comp.name) });
                }
                if n > 0 { val["blocked"] = json!(format!("{} still to connect", plural(n, "app"))); }
            }
            (st, val)
        }
    });
    {
        let s = svc.clone();
        routes.register::<post_kuvo_marketplace_agents_id_add::Spec, _, _>(Access::DesktopOrPaired, move |call| {
            let (s, raw, b) = (s.clone(), call.param("id").map(str::to_owned), parse_body(&call.request.body));
            async move {
                let id = decode_id(raw.as_deref(), false).map_err(pair_refusal)?;
                let agent = s.catalog.offered_agents().into_iter().find(|a| a.id == id).ok_or_else(|| pair_refusal(no(404, MISSING)))?;
                let comps = s.peers.computers(&s.computer_name);
                let comp = comps.iter().find(|c| c.key == str_at(&b, "computer")).ok_or_else(|| pair_refusal(no(400, "Choose a computer in your setup.")))?;
                let (st, val) = s.add_agent(&agent, comp, b, false).await;
                if st == 201 { Ok(RouteReply::json_as_kept::<201>(val)) } else { Err(pair_refusal((st, val))) }
            }
        });
    }
    reg!(routes, svc, post_kuvo_marketplace_skills_preview::Spec, |s, _q, b| {
        let from = opt(&b, "from").map(str::trim);
        let folder = if let Some(f) = from && (f.starts_with('/') || f == "~" || f.starts_with("~/")) {
            Some(f.strip_prefix("~/").map_or_else(|| if f == "~" { s.account_home.clone() } else { PathBuf::from(f) }, |r| s.account_home.join(r)))
        } else if let Some(near) = from.filter(|f| is_repo_id(f)).map(|f| s.account_home.join(f)) && near.is_dir() {
            // `owner/repo` that is also a folder here means the folder.
            Some(near)
        } else { opt(&b, "folder").map(PathBuf::from) };
        let res: Result<InstalledSkill, SkillFailure> = if let Some(dir) = folder {
            if !dir.exists() { Err(SkillFailure::new(400, "Choose a folder on this computer that contains SKILL.md.")) }
            else { local_skill(&dir).map(|p| InstalledSkill { name: p.name, files: p.files, source: p.source, origin: "folder".into(), version: None }) }
        } else {
            let given = from.map_or_else(|| Ok(b.clone()), pasted_source);
            match given { Ok(given) => s.skill_library.github_skill(&given, false).await, Err(e) => Err(e) }.map(|p| InstalledSkill { name: p.name, files: p.files, source: p.source, origin: "github".into(), version: None })
        };
        match res { Ok(sk) => s.stage_preview(sk), Err(e) => (e.status, e.told()) }
    });
    reg!(routes, svc, post_kuvo_marketplace_skills_create::Spec, |s, _q, b| match written_skill(&b, None, "") {
        None => no(400, "Fill in the name, description and instructions."),
        Some(sk) => s.save_skill_with_id(sk, b.get("was")).await,
    });
    reg!(routes, svc, post_kuvo_marketplace_skills_install::Spec, |s, _q, b| match s.find_preview(opt(&b, "preview")) {
        None => no(400, "Preview the skill again first."),
        Some(sk) => s.save_skill_with_id(sk, b.get("was")).await,
    });
    reg!(routes, svc, post_kuvo_marketplace_skills_add_to_kuvo::Spec, |s, _q, b| s.add_to_kuvo(&b).await);
    reg!(routes, svc, post_kuvo_marketplace_skills_restore::Spec, |s, _q, b| s.skill_restore(&b).await);
    reg!(routes, svc, post_kuvo_marketplace_skills_places::Spec, |s, _q, b| match opt(&b, "place").map(str::trim).filter(|p| !p.is_empty()) {
        None => no(400, "Give a folder or catalog address."),
        Some(place) => s.edit_places(|p| p.push(json!(place))),
    });
    reg!(routes, svc, delete_kuvo_marketplace_skills_places::Spec, |s, _q, b| match b.get("index").and_then(Value::as_u64) {
        None => no(400, "Choose a place to remove."),
        Some(idx) => s.edit_places(|p| if (idx as usize) < p.len() { p.remove(idx as usize); }),
    });
    reg!(routes, svc, post_kuvo_marketplace_skills_id_enabled::Spec, id(true), |s, id, _q, b| match b.get("on").and_then(Value::as_bool) {
        None => no(400, r#"Send {"on": true} or false."#),
        Some(on) => s.skill_enabled(&id, on).await,
    });
    reg!(routes, svc, post_kuvo_marketplace_skills_id_update_preview::Spec, id(true), |s, id, _q, b| match s.read_state() {
        Err(e) => e,
        Ok(st) => match st.skills.into_iter().find(|x| x.name == id).and_then(|x| Some((x.source.clone()?, x))) {
            None => no(404, MISSING),
            Some((src, installed)) => match s.newest_at(&src, opt(&b, "ref"), &id).await {
                Ok(newest) => {
                    // (A repository moves on without this skill changing.)
                    let current = same_files(&newest.files, &installed.files);
                    let (status, mut answer) = s.stage_preview(newest);
                    if current { answer["current"] = json!(true); }
                    (status, answer)
                }
                Err(e) => (e.status, e.told()),
            },
        },
    });
    reg!(routes, svc, post_kuvo_marketplace_skills_id_add::Spec, id(true), |s, id, _q, b| match s.read_state() {
        Err(e) => e,
        Ok(st) => s.add_listed(&st, &id, &b).await,
    });
    reg!(routes, svc, get_kuvo_marketplace_skills_id::Spec, id(true), |s, id, _q, _b| s.skill_get(&id).await);
    reg!(routes, svc, patch_kuvo_marketplace_skills_id::Spec, id(true), |s, id, _q, b| s.skill_patch(&id, &b).await);
    reg!(routes, svc, delete_kuvo_marketplace_skills_id::Spec, id(true), |s, id, _q, b| s.skill_delete(&id, &b).await);
}

#[cfg(test)]
#[path = "skill_update_tests.rs"]
mod skill_update_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn bots(agents: usize, search: &str, check: CatalogCheck) -> Option<Value> {
        let agents = (0..agents).map(|i| json!({ "id": format!("bot-{i}"), "title": "Garden Log", "category": "Personal", "summary": "Keep a record of the garden." })).collect();
        bots_area(agents, &HashMap::from([("q".to_owned(), search.to_owned())]), check)
    }

    #[test]
    fn no_bots_is_said_only_once_the_catalog_is_known_to_have_none() {
        assert_eq!(bots(0, "", CatalogCheck::Checking), None, "still being checked");
        let empty = bots(0, "", CatalogCheck::Current).unwrap();
        assert_eq!((&empty["count"], &empty["empty"]), (&json!(0), &json!("No ready-made bots yet.")));
        assert!(empty.get("here").is_none());
        let failed = bots(0, "", CatalogCheck::Failed).unwrap();
        assert_eq!(failed["here"]["problem"], DOWNLOAD_FAILED);
        assert_eq!(failed["empty"], DOWNLOAD_FAILED, "an app that only reads this doesn't say there are none");
    }

    #[test]
    fn a_search_with_no_match_is_told_apart_from_an_empty_catalog() {
        assert_eq!(bots(1, "invoice", CatalogCheck::Checking), None, "the check may bring one that matches");
        for check in [CatalogCheck::Current, CatalogCheck::Failed] {
            let none = bots(1, "invoice", check).unwrap();
            assert_eq!((&none["count"], &none["empty"]), (&json!(1), &json!("No bots match your search.")));
            assert!(none.get("here").is_none());
        }
        assert_eq!(bots(0, "invoice", CatalogCheck::Current).unwrap()["empty"], "No ready-made bots yet.");
    }

    #[test]
    fn known_bots_stay_listed_through_a_check_and_a_failed_one() {
        for check in [CatalogCheck::Checking, CatalogCheck::Failed, CatalogCheck::Current] {
            let listed = bots(1, "garden", check).unwrap();
            assert_eq!(listed["items"][0]["id"], "bot-0");
            assert!(listed.get("here").is_none());
        }
    }
}
