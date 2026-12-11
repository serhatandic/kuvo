//! Backup side of removal. The setup owner journals the chosen point and
//! provides the verified source generation and destination.
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use kuvo_store::{files, home::Home};
use serde::{Deserialize, Serialize};

use super::{
    Authority, Backups, CaptureSelection, Destination, DestinationStore, DiskStore, Error, PointId,
    Reason, RecoveryKey, RestorePoint, Result, Source,
};

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct ConfiguredPoint {
    source: Source,
    id: PointId,
    at: i64,
}

#[derive(Deserialize)]
struct Configuration {
    version: u64,
    source: Source,
    key: String,
    dest: Destination,
    disk: Option<u64>,
}

fn read_configuration(home: &Path) -> Result<Option<Configuration>> {
    let file = home.join("backup/configuration.json");
    let Some(bytes) = files::read(&file)? else {
        return Ok(None);
    };
    let config: Configuration = serde_json::from_slice(&bytes)?;
    if config.version != 1 {
        return Err(Error::Message("Unsupported backup configuration."));
    }
    Ok(Some(config))
}

fn disk_store(config: &Configuration, erase_boundary: &Path) -> Result<DiskStore> {
    let Destination::Disk { path } = &config.dest else {
        return Err(Error::Message(
            "The verified pre-wipe backup could not be confirmed.",
        ));
    };
    std::fs::metadata(path)
        .map_err(|error| Error::Detail(format!("reading {}: {error}", path.display())))?;
    if files::file_stamp(path)?.map(|stamp| stamp.device) != config.disk {
        return Err(Error::Message("Reconnect the selected backup disk."));
    }
    DiskStore::open(path, erase_boundary, &config.source)
}

// Daily backup configuration is retired. Only an already journaled point
// needs the legacy configuration and recovery key for verification.
pub(crate) fn with_verified_configured_disk<T>(
    home: &Path,
    erase_boundary: &Path,
    point: Option<&ConfiguredPoint>,
    commit: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let verify = || -> Result<T> {
        let Some(point) = point else { return Ok(commit()?); };
        let current = read_configuration(home)?;
        let config = current
            .filter(|config| config.source == point.source)
            .ok_or(Error::Message("The pre-wipe backup configuration changed."))?;
        let backups = Backups::new(Home::new(home.to_owned())?);
        let store = disk_store(&config, erase_boundary)?;
        backups.verify_for_wipe(
            &store,
            &point.source,
            &RecoveryKey::parse(&config.key)?,
            &point.id,
            || Ok(commit()?),
        )
    };
    verify().map_err(io::Error::other)
}

pub struct WipeExport<'a> {
    pub source: &'a Source,
    pub id: &'a PointId,
    pub at: i64,
    pub key: &'a RecoveryKey,
    pub projects: &'a [PathBuf],
    /// Archive entry names and base64url SHA-256 hashes from the source scan.
    pub attachment_hashes: Option<&'a BTreeMap<String, String>>,
}

impl Backups {
    /// Export a journaled removal point, or verify the same point after a retry.
    pub fn export_before_wipe(
        &self,
        store: &(impl DestinationStore + ?Sized),
        plan: WipeExport<'_>,
        authority: &impl Authority,
        check_source: impl FnOnce() -> Result<()>,
    ) -> Result<RestorePoint> {
        if plan.id.reason() != Reason::Wipe {
            return Err(Error::Message("Choose a pre-wipe backup point."));
        }
        let (_guard, scratch) = self.scratch()?;
        store.check_export_projects(plan.projects)?;
        self.export_locked(
            store,
            super::PointTarget {
                source: plan.source,
                key: plan.key,
                id: plan.id,
                at: plan.at,
            },
            authority,
            CaptureSelection {
                projects: plan.projects,
                attachments: plan.attachment_hashes,
            },
            scratch.path(),
            check_source,
        )
    }
}
