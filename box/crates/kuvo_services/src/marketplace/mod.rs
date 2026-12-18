//! Marketplace: catalog, installations, skill sources, app connections & loopback MCP relay,
//! bot scopes, and `kuvo/marketplace*` routes.

pub mod bots;
pub mod catalog;
pub mod connections;
pub mod installations;
mod integrations;
pub mod routes;
pub mod skill_sources;

use kuvo_os::watch::{FileSet, WatchHub};
use std::{path::Path, sync::Arc};

use kuvo_server::Registry;
use kuvo_setup::SetupHandle;

use crate::{
    config::ConfigPaths,
    skills::{library::SkillLibrary, store::SkillStore},
    vault::Resident as VaultResident,
};

pub const FEATURES: &[&str] = &["marketplace", "marketplace.skills.remove", "marketplace.integrations", "marketplace.sign-in-all", "marketplace.app-snapshot", "marketplace.skills.add-to-kuvo", "marketplace.skills.editor", "marketplace.skills.import", "marketplace.remote-sign-in", "marketplace.token-copies", "marketplace.tokens", "marketplace.vault-key"];

pub struct ResidentMarketplace {
    pub service: Arc<routes::MarketplaceService>,
    relay: Option<connections::RelayServer>,
    catalog_checks: tokio::task::JoinHandle<()>,
    projection: tokio::task::JoinHandle<()>,
    sharing: tokio::task::JoinHandle<()>,
    /// Keeps this computer's copy of the list confirmed with the main computer.
    confirming: tokio::task::JoinHandle<()>,
    /// Once a day, checks installed skills for newer versions (only on the computer that owns them).
    skill_updates: tokio::task::JoinHandle<()>,
}

impl ResidentMarketplace {
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        routes: &mut Registry,
        home: &Path,
        account_home: &Path,
        is_mac: bool,
        computer_name: String,
        setup: Option<SetupHandle>,
        vault: Arc<VaultResident>,
        skills: Arc<SkillStore>,
        skill_library: Arc<SkillLibrary>,
        peers: Arc<dyn routes::MarketplacePeers>,
    ) -> Self {
        let config = ConfigPaths::for_home(home, is_mac);
        let config_path = config.config_file.clone();
        let mut setup_changes = setup.clone();
        let mut vault_changes = vault.changes();
        let catalog = Arc::new(catalog::CatalogStore::new(home, account_home));
        let checks = catalog.clone();
        let catalog_checks = tokio::spawn(async move { checks.keep_current().await });
        let installations = Arc::new(installations::InstallationsStore::new(
            home,
            account_home,
            setup,
            skills.clone(),
            config.clone(),
        ));
        let connections = Arc::new(connections::Connections::new(
            installations.clone(),
            vault.clone(),
            config.clone(),
            computer_name.clone(),
        ));
        let relay = match connections.start_relay().await {
            Ok(server) => Some(server),
            Err(err) => {
                eprintln!("Marketplace MCP relay couldn't listen: {err}");
                None
            }
        };
        let service = Arc::new(routes::MarketplaceService::new(
            home,
            account_home,
            is_mac,
            computer_name,
            catalog,
            installations,
            connections,
            skills,
            skill_library,
            config,
            peers,
        ));
        routes::register(routes, service.clone());
        // A token another computer sends for one of these integrations is kept here, in this
        // computer's own vault, as one entered here would be (#5571).
        let keeper = Arc::downgrade(&service);
        vault.keep_tokens_with(Arc::new(move |app, name, token| {
            let keeper = keeper.clone();
            Box::pin(async move {
                match keeper.upgrade() {
                    Some(service) => service.receive_token(&app, &name, &token).await,
                    None => (503, "Integrations aren’t ready on this computer yet.".into()),
                }
            })
        }));
        let bg = service.clone();
        let mut watches = FileSet::new(WatchHub::default());
        watches.set_files(vec![
            home.join("box/marketplace/standalone-v1.json"),
            config_path,
            home.join("box/vault/items.json"),
            home.join("box/vault/key.json"),
        ]);
        // Initial installed projections must be available before the first route answer, as before.
        let initial = bg.clone();
        let initial_state = recheck(&initial, None, true).await;
        let projection = tokio::spawn(async move {
            let mut previous = initial_state;
            loop {
                let force = tokio::select! {
                    _ = watches.changed() => true,
                    result = vault_changes.changed() => if result.is_err() { break } else { true },
                    result = async {
                        match &mut setup_changes { Some(setup) => setup.changed().await, None => std::future::pending().await }
                    } => if !result { setup_changes = None; false } else { false },
                };
                previous = recheck(&bg, previous, force).await;
            }
        });
        let sharing = tokio::spawn(share_older_skills(service.clone()));
        let confirming = tokio::spawn(service.clone().keep_list_confirmed());
        let skill_updates = tokio::spawn(check_skill_updates(service.clone()));
        Self {
            service,
            relay,
            catalog_checks,
            projection,
            sharing,
            confirming,
            skill_updates,
        }
    }

    pub async fn stop(self) {
        self.service.editor.stop_all();
        self.catalog_checks.abort();
        self.projection.abort();
        self.sharing.abort();
        self.confirming.abort();
        self.skill_updates.abort();
        if let Some(relay) = self.relay {
            relay.stop().await;
        }
    }
}

/// One timer for the box: once a day, at start and every day after, check installed skills for
/// newer versions. The service does nothing on a computer that doesn't own the shared list.
async fn check_skill_updates(service: Arc<routes::MarketplaceService>) {
    use kuvo_os::timer_fires::{self, Timer};
    use std::time::Duration;
    let mut daily = timer_fires::interval(Timer::SkillsUpdateCheck, Duration::from_secs(24 * 60 * 60));
    daily.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        daily.tick().await;
        service.check_skill_updates().await;
    }
}

/// COMPAT(2027-03-11): This computer's older skills (from before the shared library) are shared with every computer
/// once, by themselves: soon after it starts (its computers have found each other by then), then
/// again in a while where one waited on a computer or the main computer, and twice a day for
/// one put in its skill folder another way.
/// Goes when all supported peers, clients and rollback releases use the replacement.
async fn share_older_skills(service: Arc<routes::MarketplaceService>) {
    use kuvo_os::timer_fires::{self, Timer};
    use std::time::Duration;
    let mut wait = Duration::from_secs(30);
    loop {
        timer_fires::sleep(Timer::SkillsShare, wait).await;
        wait = if service.share_legacy_skills().await {
            (wait * 2).clamp(Duration::from_secs(60), Duration::from_secs(30 * 60))
        } else {
            Duration::from_secs(12 * 60 * 60)
        };
    }
}

/// An empty installation with no prior projection needs no vault read, skill scan or lock.
/// A previous installation may have left projection files or credentials to clean away, including
/// credentials removed from the setup while this computer's vault was locked.
async fn recheck(
    svc: &Arc<routes::MarketplaceService>,
    previous: Option<installations::Installations>,
    force: bool,
) -> Option<installations::Installations> {
    // The file work stays on the blocking pool; the vault is read on its own thread.
    let checked = svc.clone();
    let (state, reconcile) = tokio::task::spawn_blocking(move || changed_state(&checked, previous, force)).await.ok().flatten()?;
    if reconcile {
        // (A projection step that panics is tried again with the next change, as it was.)
        let files = svc.clone();
        tokio::task::spawn_blocking(move || files.installations.project_skills(Some(&files.bots_dir))).await.ok()?;
        let _ = svc.connections.project_apps(Some(&state.apps)).await;
        svc.connections.clean_removed_connections().await;
    }
    Some(state)
}

/// The installation list now, and whether it needs projecting.
fn changed_state(
    svc: &routes::MarketplaceService,
    previous: Option<installations::Installations>,
    force: bool,
) -> Option<(installations::Installations, bool)> {
    let state = svc.installations.read().ok()?;
    let nonempty = |state: &installations::Installations| {
        !state.apps.is_empty()
            || !state.removed_apps.is_empty()
            || !state.skills.is_empty()
            || state
                .removed_skills
                .as_ref()
                .is_some_and(|items| !items.is_empty())
    };
    let changed = previous.as_ref() != Some(&state);
    let prior = svc
        .installations
        .marketplace_dir
        .join("mcp-projection-v1.json")
        .exists()
        || svc.installations.marketplace_dir.join("mcp-tools-v1.json").exists()
        || svc
            .installations
            .marketplace_dir
            .join("standalone-v1.json")
            .exists()
        || previous.as_ref().is_some_and(nonempty)
        // On startup an unfinished skill move may be the only local evidence
        // of a projection from a setup this computer has since left.
        || (previous.is_none() && (svc.skills.skills_dir.exists() || svc.skills.trash_dir.exists()));
    Some((state.clone(), (force || changed) && (nonempty(&state) || prior)))
}
