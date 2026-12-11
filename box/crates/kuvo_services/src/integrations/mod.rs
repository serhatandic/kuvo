//! Integrations (`kuvo/integrations*`), integration keys (`kuvo/keys*`), MCP setup snippet
//! parsing, and startup integration upgrades.

pub mod host;
pub mod keys;
pub mod mcp_setup;
pub mod routes;
pub mod upgrade;

use std::{path::Path, sync::Arc};

use kuvo_server::Registry;

use crate::config::ConfigPaths;

/// All features advertised by the integrations and keys routes.
pub const FEATURES: &[&str] = &["integrations", "keys"];

/// Start and register integrations, keys, and config routes for one box home.
pub fn register(routes: &mut Registry, home: &Path, is_mac: bool, setup: kuvo_setup::SetupHandle, browser: crate::browser::manager::Sites, engine: Option<kuvo_engine::Engine>) -> Arc<keys::KeyStore> {
    let config = ConfigPaths::for_home(home, is_mac);
    let catalog_file = upgrade::integrations_file_for(home, is_mac);
    // The carried catalogue is still used to upgrade already-installed Chrome DevTools.
    let popular_file = kuvo_store::home::carried(home, "mcp-catalog.json");
    upgrade::upgrade_before_engine(&config, &catalog_file, &popular_file);
    let key_store = Arc::new(keys::KeyStore::for_home(home, is_mac));
    let mut integrations = routes::IntegrationsService::new(home, config.clone(), key_store.clone(), browser);
    if let Some(engine) = engine {
        integrations = integrations.with_engine(engine);
    }
    let integrations = Arc::new(integrations);
    crate::config::register(routes, config.clone(), setup);
    crate::git_preferences::register(routes, config.clone());
    keys::register(routes, key_store.clone());
    routes::register(routes, integrations);
    let upgrade_keys = key_store.clone();
    tokio::spawn(async move {
        upgrade::upgrade_integrations(&config, &upgrade_keys, &catalog_file, &popular_file).await;
    });
    key_store
}
