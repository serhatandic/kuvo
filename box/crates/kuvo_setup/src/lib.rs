//! Setup authority, signed checkpoints and the shared values accepted by the main computer.

#[macro_use]
extern crate kuvo_log;

mod custody;
pub mod activity_card;
pub mod pause_caps;
pub mod ring_pins;
pub mod usage_notices;
pub mod choices;
pub mod auto_archive;
pub mod bot_suggestions;
mod actor;
pub mod marketplace_data;
pub mod backup;
mod checkpoint;
mod cleanup;
mod discovery;
mod document;
mod edits;
pub mod held_edits;
pub mod installer;
mod preferences;
mod routes;
pub mod seed;
pub mod set_up_on;
mod saved_over_ssh;

mod lease;
mod mac_host;
mod model;
mod names;
mod storage;

use std::{io, path::PathBuf};

use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("This computer couldn't read its setup.")]
    SetupUnavailable,
    #[error("This computer's setup stopped on an error and started again. Try again.")]
    Restarted,
    #[error("{0}")]
    Installer(String),
    #[error(transparent)]
    InstallerLayout(#[from] kuvo_store::layout::Error),
    #[error("{action} {path}: {source}")]
    File {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("reading {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("unsupported {0} format")]
    Version(&'static str),
    #[error("Personality library format version {0} is unsupported (this build writes 1).")]
    PersonalityVersion(String),
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("This device no longer has access to change setup devices.")]
    DevicePermission,
    #[error("This app was removed from your devices.")]
    DeviceRemoved,
    #[error("The main computer needs its update first.")]
    OlderMain,
    #[error("setup authority changed")]
    Conflict,
    #[error("Kuvo's relay can't be reached. Setup changes will resume when it reconnects.")]
    Fenced,
    #[error("setup preferences exceed their saved capacity")]
    Capacity,
    #[error("relay lease request: {0}")]
    Relay(#[from] reqwest::Error),
    /// Kuvo Helper answered, but not with what it was asked (`mac_host`).
    #[error("Kuvo Helper {path}: {}", helper_refusal(*.http, .said))]
    Helper {
        path: String,
        http: u16,
        said: HelperRefusal,
    },
    /// Kuvo Helper didn't answer, or not in a way that can be read.
    #[error("Kuvo Helper {path}: {source}")]
    HelperUnreachable {
        path: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("signed setup document: {0}")]
    Document(#[from] kuvo_wire::documents::Error),
}

/// What Kuvo Helper says with a refusal. Its first versions say only the message.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct HelperRefusal {
    message: Option<String>,
    /// `locked`: the Keychain is, whoever asks. `refused`: it's open, and doesn't let this Helper.
    reason: Option<String>,
    /// The Keychain item's name, and the `OSStatus` macOS gave.
    item: Option<String>,
    status: Option<i64>,
}

fn helper_refusal(http: u16, said: &HelperRefusal) -> String {
    let item = said.item.as_deref().unwrap_or("an item");
    let status = said
        .status
        .map(|status| format!(" (OSStatus {status})"))
        .unwrap_or_default();
    let message = said.message.as_deref().unwrap_or_default();
    match said.reason.as_deref() {
        Some("locked") => {
            format!("the Keychain is locked, so it couldn't read {item}{status}. {message}")
        }
        // (Its message is about a locked Mac, which this isn't.)
        Some("refused") => format!("the Keychain doesn't let this Kuvo Helper read {item}{status}"),
        _ if message.is_empty() => format!("it answered with HTTP status {http}"),
        _ => message.to_owned(),
    }
}

fn object(value: Value) -> serde_json::Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => unreachable!("the setup writer constructs an object"),
    }
}

fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| Error::Invalid("system randomness"))?;
    Ok(bytes)
}

pub use actor::{
    AcceptedQueueLabels, LabelsNotSaved, Lapsed, ManagedDeviceChange, ManagedDeviceGrant, ManagedDeviceSave,
    MarketplaceSetup, ModelStar, PersonalityChanges, PreparedSetup, QueueLabel, QueueLabelLibrary, MOST_LABELS,
    PrimaryBot, PrimaryDecision, QueueNumberAllocation, QueueNumberLease, QueueSetup, SetupHandle, SetupRuntime, UsageSetup, VaultCatalogChanges, VaultSetup,
};
pub use actor::analytics::{AnalyticsChanged, Here as AnalyticsHere, SetupAnalytics, Shared as SharedAnalytics};
pub use actor::removal::files_first::{FilesOfItems, Leaving};
pub use discovery::locate;
pub use installer::carried::JoinedWork;
pub use model::{Receipt, SharedKind};

/// Relay used when a new setup has no saved relay.
pub const DEFAULT_RELAY: &str = "wss://link.kuvo.run";

/// The saved relay address setups used before the default moved to [`DEFAULT_RELAY`].
pub const LEGACY_RELAY: &str = "wss://kuvolink.porigam.com.tr";

/// A saved setup or invitation can still point to a public relay. Check at
/// connection time without changing the address on disk or the lease rules.
pub fn relay_allowed(relay: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(relay) else { return false };
    match url.host_str().map(|s| s.trim_end_matches('.')) {
        Some("link.kuvo.run" | "kuvolink.porigam.com.tr") => kuvo_keeper::live_services::allows(DEFAULT_RELAY),
        _ => true,
    }
}

#[test]
fn public_relays_stay_offline_in_development() {
    for relay in [DEFAULT_RELAY, LEGACY_RELAY, "wss://LINK.kuvo.run:443/"] {
        assert!(!relay_allowed(relay));
    }
    assert!(relay_allowed("ws://127.0.0.1:3465"));
}

/// Move a saved relay that is still [`LEGACY_RELAY`] (a trailing slash allowed) to
/// [`DEFAULT_RELAY`]. Any other address stays exactly as it is.
pub fn migrate_relay(relay: &str) -> &str {
    if relay.strip_suffix('/').unwrap_or(relay) == LEGACY_RELAY {
        DEFAULT_RELAY
    } else {
        relay
    }
}

/// What a computer whose release reads the setup's analytics switch says it answers.
pub const ANALYTICS_FEATURE: &str = kuvo_peers::setup_lists::SETUP_ANALYTICS;
/// What a computer whose release reads the setup's instructions for every session says it answers.
pub const INSTRUCTIONS_FEATURE: &str = actor::instructions::FEATURE;
/// Reads the Vault's list beside the setup, a row per login (`SharedKind::VaultList`).
pub const VAULT_LIST_FEATURE: &str = "vault.list";
pub use routes::{Settled, PERSONALITY_EXCHANGE, RecordEditAnswer, RecordEditCall, RecordEditFuture, RecordEdits};

pub use preferences::{project_app_personalities, project_kit_personalities};
pub use installer::brought::BroughtComputer;
pub use saved_over_ssh::{SavedMachine, SavedOutput, account_held, with_saved_machine};

pub mod leaving;
pub mod uninstall;
pub mod wipe;
