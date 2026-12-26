//! Marketplace: catalog, installations, skill sources, app connections & loopback MCP relay,
//! bot scopes, and `kuvo/marketplace*` routes.

pub mod bots;
pub mod catalog;
pub mod connections;
pub mod installations;
mod integrations;
pub mod routes;
pub mod skill_sources;
mod waits;

pub use routes::{SkillUpdatesNotice, SkillUpdatesTeller};
pub use waits::{LookedNotice, LookedTeller};

use kuvo_os::watch::{FileSet, WatchHub};
use std::{path::Path, sync::Arc, time::Duration};

use kuvo_server::Registry;
use kuvo_setup::SetupHandle;

use crate::{
    config::ConfigPaths,
    skills::{library::SkillLibrary, store::SkillStore},
    vault::Resident as VaultResident,
};

pub const FEATURES: &[&str] = &["marketplace", "marketplace.skills.remove", "marketplace.integrations", "marketplace.sign-in-all", "marketplace.app-snapshot", "marketplace.skills.add-to-kuvo", "marketplace.skills.chat", "marketplace.skills.import", "marketplace.look", "marketplace.remote-sign-in", "marketplace.token-copies", "marketplace.tokens", "marketplace.turn-off", "marketplace.vault-key"];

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
    /// Looks again at what GitHub made wait, and tells what it found.
    waits: tokio::task::JoinHandle<()>,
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
        tell_skill_updates: routes::SkillUpdatesTeller,
        tell_looked: LookedTeller,
    ) -> Self {
        let config = ConfigPaths::for_home(home, is_mac);
        let setup_for_checks = setup.clone();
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
        service.give_skill_updates_teller(tell_skill_updates);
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
        let mut settings = kuvo_store::settings_store::changes(home, &[kuvo_store::settings_store::SETTINGS]);
        let mut watches = FileSet::new(WatchHub::default());
        watches.set_files(vec![
            home.join("box/marketplace/standalone-v1.json"),
            home.join("box/vault/items.json"),
            home.join("box/vault/key.json"),
        ]);
        // Initial installed projections must be available before the first route answer, as before.
        let initial = bg.clone();
        let initial_state = recheck(&initial, None, true).await;
        let projection = tokio::spawn(async move {
            let mut previous = initial_state;
            let mut computers = bg.peers.changes();
            loop {
                let force = tokio::select! {
                    // (A card about a computer says when that one is away.)
                    () = computers.changed() => {
                        if let Some(proposals) = bg.proposals.get() { proposals.changed(); }
                        continue;
                    }
                    _ = watches.changed() => true,
                    () = settings.changed() => true,
                    result = vault_changes.changed() => if result.is_err() { break } else { true },
                    result = async {
                        match &mut setup_changes { Some(setup) => setup.changed().await, None => std::future::pending().await }
                    } => if !result { setup_changes = None; false } else { false },
                };
                previous = recheck(&bg, previous, force).await;
                if let Some(proposals) = bg.proposals.get() {
                    proposals.settle().await;
                    proposals.changed();
                }
            }
        });
        let sharing = tokio::spawn(share_older_skills(service.clone()));
        let confirming = tokio::spawn(service.clone().keep_list_confirmed());
        let skill_updates = tokio::spawn(check_skill_updates(service.clone(), setup_for_checks));
        let looking = service.clone();
        let waits = tokio::spawn(async move {
            looking.waits.run(|wait| looking.look_later(wait), |notice| tell_looked(notice)).await;
        });
        Self {
            service,
            relay,
            catalog_checks,
            projection,
            sharing,
            confirming,
            skill_updates,
            waits,
        }
    }

    pub async fn stop(self) {
        self.catalog_checks.abort();
        self.projection.abort();
        self.sharing.abort();
        self.confirming.abort();
        self.skill_updates.abort();
        self.waits.abort();
        if let Some(relay) = self.relay {
            relay.stop().await;
        }
    }
}

const SKILL_CHECK_DAY: i64 = 24 * 60 * 60;
/// Wait this long after start when there is no usable last-check time, so a restart doesn't
/// fetch every skill at once.
const SKILL_CHECK_START_DELAY: i64 = 10 * 60;

/// How long until the next daily skill check: 24 hours after the last check, or a short while
/// after the box started when there is no usable last check time yet.
pub(crate) fn skill_check_wait(last: Option<i64>, started: i64, now: i64) -> Duration {
    if let Some(checked) = last.filter(|checked| *checked > 0 && *checked <= now + SKILL_CHECK_DAY) {
        return Duration::from_secs((checked + SKILL_CHECK_DAY - now).max(0) as u64);
    }
    Duration::from_secs((started + SKILL_CHECK_START_DELAY - now).max(0) as u64)
}

/// One timer for the box: checks the owner's skills once a day, waits for the last check's time
/// on start, and starts checking soon when this computer becomes the owner. Clears what was
/// found when it stops being the owner.
pub(crate) async fn skill_update_loop(
    service: Arc<routes::MarketplaceService>,
    owner_changes: tokio::sync::watch::Receiver<bool>,
) {
    use kuvo_os::timer_fires::{self, Timer};
    let started = kuvo_store::now_secs();
    let mut changes = owner_changes.clone();
    let values = owner_changes;
    let mut owner = *values.borrow();
    if !owner {
        service.forget_skill_updates();
    }
    let mut last = service.last_skill_check();
    let mut due = owner.then(|| tokio::time::Instant::now() + skill_check_wait(last, started, started));
    let mut changes_open = true;
    loop {
        let sleep_due = due;
        let sleep = async move {
            match sleep_due {
                Some(at) => timer_fires::sleep_until(Timer::SkillsUpdateCheck, at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = sleep, if due.is_some() => {
                if *values.borrow() {
                    service.check_skill_updates().await;
                    last = Some(kuvo_store::now_secs());
                    let now = kuvo_store::now_secs();
                    due = Some(tokio::time::Instant::now() + skill_check_wait(last, started, now));
                } else {
                    owner = false;
                    service.forget_skill_updates();
                    due = None;
                }
            }
            changed = changes.changed(), if changes_open => {
                if changed.is_err() {
                    changes_open = false;
                    continue;
                }
                let owns = *values.borrow();
                if owns {
                    if !owner {
                        last = service.last_skill_check();
                        let now = kuvo_store::now_secs();
                        due = Some(tokio::time::Instant::now() + skill_check_wait(last, started, now));
                    }
                    owner = true;
                } else {
                    owner = false;
                    service.forget_skill_updates();
                    due = None;
                }
            }
        }
    }
}

/// The task that watches the setup and runs the skill check loop with this computer's
/// ownership. One watcher lives as long as the task; the watch channel keeps the latest
/// ownership value for the loop.
async fn check_skill_updates(service: Arc<routes::MarketplaceService>, setup: Option<SetupHandle>) {
    let owner = service.owns_skill_library();
    let (sender, receiver) = tokio::sync::watch::channel(owner);
    let watcher = setup.map(|mut setup| {
        let service = service.clone();
        let sender = sender.clone();
        tokio::spawn(async move {
            while setup.changed().await {
                if sender.send(service.owns_skill_library()).is_err() {
                    break;
                }
            }
        })
    });
    struct AbortOnDrop(tokio::task::JoinHandle<()>);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) { self.0.abort(); }
    }
    let _watcher = watcher.map(AbortOnDrop);
    skill_update_loop(service, receiver).await;
    drop(sender);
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
        service.installations.migrate_inline().await;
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
    let state = svc.installations.manifest().ok()?;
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
