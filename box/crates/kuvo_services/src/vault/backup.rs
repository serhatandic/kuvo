//! Encrypted single-file Vault backup and restore.
//!
//! Five local-only routes implement backing up the Vault to one password-protected
//! `.kuvobackup` file and restoring it without ever overwriting existing items:
//! 1. `POST kuvo/vault/backup`: snapshots locally available Vault items (all kinds,
//!    including "only on this computer" items, excluding integration tokens) with
//!    their permissions, encrypts them with Argon2id + AES-256-GCM (header
//!    authenticated as AAD), writes to a private temp file beside the target,
//!    reads it back and verifies it, then atomically renames it into place.
//! 2. `GET kuvo/vault/backup/last`: returns when and where the last backup was made
//!    on this computer (never the password or anything derived from it).
//! 3. `POST kuvo/vault/backup/open`: authenticates and decrypts a `.kuvobackup` file,
//!    stages the items only in zeroized memory for 10 minutes under a token, and
//!    returns a value-free preview of what restoring would do.
//! 4. `POST kuvo/vault/backup/restore`: restores staged items without overwriting
//!    anything, keeping matching grants on this setup and dropping missing bot or
//!    project grants (falling back to nobody when none match).
//! 5. `POST kuvo/vault/backup/forget`: immediately wipes and drops a staged backup.

mod format;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_vault_backup_last, post_kuvo_vault_backup, post_kuvo_vault_backup_forget,
    post_kuvo_vault_backup_open, post_kuvo_vault_backup_restore,
};
use kuvo_server::{Access, DispatchRequest, Refusal, Registry};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use subtle::ConstantTimeEq;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

use self::format::{
    BackupError, BackupGrant, BackupItem, BackupPayload, Password, open_file, seal_bytes,
    validate_destination_path, write_verified_file,
};
use super::{
    Error, Grant, How, Item, Kind, TAMPERED, Values, Who,
    crypto,
    helper::millis,
    import::{append_within_limit, canonical_site, normalized_username},
    items::one_line,
    routes::{CLIENTS_ONLY, Resident, VerifiedVaultClient, on_this_computer, typed},
    store::Choice,
};

const LOCAL_ONLY_MESSAGE: &str =
    "Vault backups work only on this computer, never over the relay or SSH.";
const TOKEN_EXPIRED_MESSAGE: &str =
    "That backup preview expired or was already restored; choose the backup file again.";
const LAST_BACKUP_REL: &str = "box/vault/backup-last.json";
const STAGED_TTL: Duration = Duration::from_secs(600);
const MAX_STAGED: usize = 4;
const MAX_CONCURRENT_KDF: usize = 2;
const VALUE_READ_CHUNK: usize = 256;

/// In-memory staging store for opened backups awaiting restore confirmation,
/// plus concurrency controls for Argon2id derivations and restores.
///
/// Intentionally does NOT implement `Debug`. Every staged value lives in
/// `Secret` (`Zeroizing<String>`) and is wiped on restore, forget, 10-minute
/// expiry, or resident drop.
pub(super) struct Backups {
    entries: Mutex<HashMap<String, StagedBackup>>,
    kdf_permits: Arc<Semaphore>,
    restore_lock: AsyncMutex<()>,
}

struct StagedBackup {
    created_at: Instant,
    items: Vec<BackupItem>,
}

impl Backups {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(HashMap::new()),
            kdf_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_KDF)),
            restore_lock: AsyncMutex::new(()),
        })
    }

    fn insert(
        self: &Arc<Self>,
        items: Vec<BackupItem>,
        now: Instant,
    ) -> Result<String, BackupError> {
        let token = new_token()?;
        {
            let mut map = self.entries.lock().map_err(|_| {
                BackupError::new(503, "resident_stopped", "The vault's resident stopped.")
            })?;
            evict_expired(&mut map, now);
            while map.len() >= MAX_STAGED {
                if let Some(oldest) = map
                    .iter()
                    .min_by_key(|(_, entry)| entry.created_at)
                    .map(|(k, _)| k.clone())
                {
                    map.remove(&oldest);
                } else {
                    break;
                }
            }
            map.insert(
                token.clone(),
                StagedBackup {
                    created_at: now,
                    items,
                },
            );
        }
        // Automatically wipe after TTL even if no further backup route is called.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let weak: Weak<Self> = Arc::downgrade(self);
            let token_for_timer = token.clone();
            handle.spawn(async move {
                tokio::time::sleep(STAGED_TTL).await;
                if let Some(backups) = weak.upgrade()
                    && let Ok(mut map) = backups.entries.lock()
                {
                    let expired = map
                        .get(&token_for_timer)
                        .is_some_and(|entry| entry.created_at.elapsed() >= STAGED_TTL);
                    if expired {
                        map.remove(&token_for_timer);
                    }
                }
            });
        }
        Ok(token)
    }

    fn take(&self, token: &str, now: Instant) -> Result<Option<StagedBackup>, BackupError> {
        let mut map = self.entries.lock().map_err(|_| {
            BackupError::new(503, "resident_stopped", "The vault's resident stopped.")
        })?;
        evict_expired(&mut map, now);
        Ok(map.remove(token))
    }

    fn restore(&self, token: String, staged: StagedBackup, now: Instant) {
        if now.saturating_duration_since(staged.created_at) >= STAGED_TTL {
            return;
        }
        if let Ok(mut map) = self.entries.lock() {
            evict_expired(&mut map, now);
            if map.len() < MAX_STAGED {
                map.entry(token).or_insert(staged);
            }
        }
    }

    fn forget(&self, token: &str, now: Instant) {
        if let Ok(mut map) = self.entries.lock() {
            evict_expired(&mut map, now);
            map.remove(token);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.lock().map(|m| m.len()).unwrap_or(0)
    }
}

fn evict_expired(map: &mut HashMap<String, StagedBackup>, now: Instant) {
    map.retain(|_, entry| now.saturating_duration_since(entry.created_at) < STAGED_TTL);
}

fn new_token() -> Result<String, BackupError> {
    let random = crypto::random::<24>().map_err(|_| {
        BackupError::new(
            503,
            "random_failed",
            "Couldn't generate a backup preview token.",
        )
    })?;
    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut token = String::with_capacity(28);
    token.push_str("bkp_");
    for byte in random.iter() {
        token.push(char::from(alphabet[(byte % 36) as usize]));
    }
    Ok(token)
}

/// Request body for `POST kuvo/vault/backup` and `POST kuvo/vault/backup/open`.
/// Intentionally does NOT implement `Debug`.
#[derive(Deserialize)]
struct PathPasswordRequest {
    path: String,
    password: Password,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LastBackup {
    at: u64,
    path: String,
    items: usize,
    size: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExcludedItem {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    computer: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BackupReply {
    path: String,
    items: usize,
    size: u64,
    created_at: u64,
    excluded: Vec<ExcludedItem>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct KindCounts {
    sign_ins: usize,
    api_keys: usize,
    ssh_keys: usize,
    files: usize,
    notes: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenReply {
    token: String,
    created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    computer: Option<String>,
    total: usize,
    to_add: usize,
    already_in_vault: usize,
    will_rename: usize,
    only_here_count: usize,
    by_kind: KindCounts,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AddedRestoreItem {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    original_name: Option<String>,
    kind: Kind,
    renamed: bool,
    only_here: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExistingRestoreItem {
    id: String,
    name: String,
    kind: Kind,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FailedRestoreItem {
    name: String,
    kind: Kind,
    reason: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RestoreReply {
    added: Vec<AddedRestoreItem>,
    already_in_vault: Vec<ExistingRestoreItem>,
    failed: Vec<FailedRestoreItem>,
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn backup_refusal(error: BackupError) -> Refusal {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_REQUEST);
    let mut body = Map::new();
    body.insert("message".into(), json!(error.message));
    body.insert("code".into(), json!(error.code));
    Refusal::json(status, Value::Object(body))
}

fn vault_refusal(error: Error) -> Refusal {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut body = Map::new();
    body.insert("message".into(), json!(error.to_string()));
    if error.status == 423 {
        body.insert("code".into(), json!("vault_locked"));
    } else if error.status == 403 && error.message == CLIENTS_ONLY {
        body.insert("code".into(), json!("clients_only"));
    }
    Refusal::json(status, Value::Object(body))
}

fn parse_path_password(request: &DispatchRequest) -> Result<PathPasswordRequest, BackupError> {
    serde_json::from_slice(&request.body).map_err(|_| {
        BackupError::new(
            400,
            "invalid_request",
            "Choose a backup file path and enter a password.",
        )
    })
}

pub(super) fn register(resident: &Arc<Resident>, routes: &mut Registry) {
    // POST kuvo/vault/backup
    let r = resident.clone();
    routes.register::<post_kuvo_vault_backup::Spec, _, _>(Access::Any, move |call| {
        let resident = r.clone();
        async move {
            if !on_this_computer(&call.request) {
                return Err(backup_refusal(BackupError::new(
                    403,
                    "local_only",
                    LOCAL_ONLY_MESSAGE,
                )));
            }
            let body = parse_path_password(&call.request).map_err(backup_refusal)?;
            let normalized_password = body
                .password
                .validate_for_backup()
                .map_err(backup_refusal)?;
            drop(body.password);

            let path_str = body.path.trim().to_owned();
            let path = PathBuf::from(&path_str);
            validate_destination_path(&path).map_err(backup_refusal)?;

            let (request, verified) = (
                call.request.clone(),
                call.extension::<VerifiedVaultClient>().cloned(),
            );

            // Step 1: Capture vault metadata, grants, and consistency stamp.
            let snap_start = resident
                .on_lane(move |resident| {
                    resident.with(|local| {
                        local.client_as(&request, verified.as_ref())?;
                        local.require_unlocked()?;
                        let state = local.vault.state(true)?;
                        if state.tampered {
                            return Err(Error::refused(409, TAMPERED));
                        }
                        let (items, grants, fleet_stamp) = snapshot_inventory(resident, local)?;
                        let (here_key, computer_name, computer_names) =
                            computer_directory(resident);
                        Ok(SnapshotStart {
                            before_generations: state.generations,
                            before_fleet: fleet_stamp,
                            items,
                            grants,
                            here_key,
                            computer_name,
                            computer_names,
                        })
                    })
                })
                .await
                .map_err(vault_refusal)?;

            if snap_start.items.is_empty() {
                return Err(backup_refusal(BackupError::new(
                    400,
                    "vault_empty",
                    "Your Vault has no items to back up.",
                )));
            }

            // Index grants by item id, keeping grants relevant to this computer or broad/bot grants.
            let mut grants_by_item: HashMap<String, Vec<BackupGrant>> = HashMap::new();
            for grant in snap_start.grants {
                if let Who::Project { .. } = &grant.who
                    && let Some(comp) = grant.computer.as_deref()
                    && comp != "here"
                    && Some(comp) != snap_start.here_key.as_deref()
                {
                    continue;
                }
                let entry = grants_by_item.entry(grant.item).or_default();
                let bg = BackupGrant {
                    who: grant.who,
                    how: grant.how,
                };
                if !entry.contains(&bg) {
                    entry.push(bg);
                }
            }

            // Partition items into locally-available candidates vs items held only on another computer.
            let (local_candidates, mut excluded) = partition_local_and_excluded(
                snap_start.items,
                snap_start.here_key.as_deref(),
                &snap_start.computer_names,
            );

            // Step 2: Read values in bounded chunks so large vaults don't starve the lane
            // and concurrent mutations are caught by the consistency check.
            let mut backup_items = Vec::with_capacity(local_candidates.len());
            for chunk in local_candidates.chunks(VALUE_READ_CHUNK) {
                let ids: Vec<(String, Vec<String>)> = chunk
                    .iter()
                    .map(|item| (item.id.clone(), item.fields.clone()))
                    .collect();
                let chunk_values = resident
                    .on_lane(move |resident| {
                        resident.with(|local| {
                            local.require_unlocked()?;
                            let mut out = Vec::with_capacity(ids.len());
                            for (id, expected_fields) in ids {
                                match local.vault.values(&id) {
                                    Ok(values) => {
                                        if !expected_fields
                                            .iter()
                                            .all(|field| values.contains_key(field))
                                        {
                                            return Err(Error::refused(
                                                409,
                                                "Your Vault changed while the backup was running. Try again.",
                                            ));
                                        }
                                        out.push(Some(values));
                                    }
                                    Err(err) if err.status == 404 => {
                                        out.push(None);
                                    }
                                    Err(err) => return Err(err),
                                }
                            }
                            Ok(out)
                        })
                    })
                    .await
                    .map_err(vault_refusal)?;

                for (item, maybe_values) in chunk.iter().zip(chunk_values) {
                    let Some(values) = maybe_values else {
                        let computer = item
                            .only_on_computer
                            .as_deref()
                            .or(item.origin.as_deref())
                            .and_then(|key| snap_start.computer_names.get(key).cloned());
                        excluded.push(ExcludedItem {
                            id: item.id.clone(),
                            name: item.name.clone(),
                            computer,
                        });
                        continue;
                    };
                    let grants = grants_by_item.remove(&item.id).unwrap_or_default();
                    backup_items.push(BackupItem {
                        id: item.id.clone(),
                        kind: item.kind,
                        name: item.name.clone(),
                        sites: item.sites.clone(),
                        username: item.username.clone(),
                        ssh_public_key: item.ssh_public_key.clone(),
                        file_name: item.file_name.clone(),
                        readable: item.readable,
                        sign_in_only: item.sign_in_only,
                        only_here: item.only_on_computer.is_some(),
                        created: Some(item.created),
                        changed: Some(item.changed),
                        values,
                        grants,
                    });
                }
            }

            #[cfg(test)]
            run_snapshot_hook(&resident).await;

            // Step 3: Verify the Vault didn't change while we were reading its items and values.
            let before_generations = snap_start.before_generations;
            let before_fleet = snap_start.before_fleet;
            let consistent = resident
                .on_lane(move |resident| {
                    resident.with(|local| {
                        let after = local.vault.state(true)?;
                        if after.tampered || after.generations != before_generations {
                            return Ok(false);
                        }
                        let (_, _, after_fleet) = snapshot_inventory(resident, local)?;
                        Ok(after_fleet == before_fleet)
                    })
                })
                .await
                .map_err(vault_refusal)?;

            if !consistent {
                return Err(backup_refusal(BackupError::new(
                    409,
                    "vault_changed",
                    "Your Vault changed while the backup was running. Try again.",
                )));
            }

            if backup_items.is_empty() {
                return Err(backup_refusal(BackupError::new(
                    400,
                    "nothing_available_here",
                    "None of your Vault items have their values on this computer, so there's nothing to back up here.",
                )));
            }

            let item_count = backup_items.len();
            let created_at = millis();
            let payload = BackupPayload {
                version: 1,
                created_at,
                computer: snap_start.computer_name,
                items: backup_items,
            };

            // Step 4: Derive key, encrypt, write temp file, read back and verify, then rename.
            let _permit = resident
                .backups
                .kdf_permits
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| {
                    backup_refusal(BackupError::new(
                        503,
                        "resident_stopped",
                        "The vault's resident stopped.",
                    ))
                })?;

            let cancelled = Arc::new(AtomicBool::new(false));
            let _cancel_guard = CancelOnDrop(cancelled.clone());
            let path_for_write = path.clone();

            let size = tokio::task::spawn_blocking(move || {
                let (sealed, key) = seal_bytes(&payload, &normalized_password)?;
                drop(normalized_password);
                drop(payload);
                write_verified_file(&path_for_write, &sealed, &key, item_count, &cancelled)
            })
            .await
            .map_err(|_| {
                backup_refusal(BackupError::new(
                    503,
                    "resident_stopped",
                    "The vault's resident stopped.",
                ))
            })?
            .map_err(backup_refusal)?;

            // Step 5: Remember when and where the last backup was made (never the password).
            let last_record = LastBackup {
                at: created_at,
                path: path_str.clone(),
                items: item_count,
                size,
            };
            let last_file = resident.broker.home.join(LAST_BACKUP_REL);
            let _ = tokio::task::spawn_blocking(move || save_last_backup(&last_file, &last_record))
                .await;

            typed::<post_kuvo_vault_backup::Spec, 200>(BackupReply {
                path: path_str,
                items: item_count,
                size,
                created_at,
                excluded,
            })
        }
    });

    // GET kuvo/vault/backup/last
    let r = resident.clone();
    routes.register::<get_kuvo_vault_backup_last::Spec, _, _>(Access::Any, move |call| {
        let resident = r.clone();
        async move {
            if !on_this_computer(&call.request) {
                return Err(backup_refusal(BackupError::new(
                    403,
                    "local_only",
                    LOCAL_ONLY_MESSAGE,
                )));
            }
            verify_client_without_unlock(
                &resident,
                call.request.clone(),
                call.extension::<VerifiedVaultClient>().cloned(),
            )
            .await?;

            let last_file = resident.broker.home.join(LAST_BACKUP_REL);
            let last = tokio::task::spawn_blocking(move || read_last_backup(&last_file))
                .await
                .map_err(|_| {
                    backup_refusal(BackupError::new(
                        503,
                        "resident_stopped",
                        "The vault's resident stopped.",
                    ))
                })?;

            typed::<get_kuvo_vault_backup_last::Spec, 200>(json!({ "last": last }))
        }
    });

    // POST kuvo/vault/backup/open
    let r = resident.clone();
    routes.register::<post_kuvo_vault_backup_open::Spec, _, _>(Access::Any, move |call| {
        let resident = r.clone();
        async move {
            if !on_this_computer(&call.request) {
                return Err(backup_refusal(BackupError::new(
                    403,
                    "local_only",
                    LOCAL_ONLY_MESSAGE,
                )));
            }
            let body = parse_path_password(&call.request).map_err(backup_refusal)?;
            let (request, verified) = (
                call.request.clone(),
                call.extension::<VerifiedVaultClient>().cloned(),
            );

            // Check auth & unlock state before running Argon2id.
            // A computer with no Vault yet (`made == false`) is NOT locked and works here.
            resident
                .on_lane(move |resident| {
                    resident.with(|local| {
                        local.client_as(&request, verified.as_ref())?;
                        local.require_unlocked()?;
                        Ok(())
                    })
                })
                .await
                .map_err(vault_refusal)?;

            let _permit = resident
                .backups
                .kdf_permits
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| {
                    backup_refusal(BackupError::new(
                        503,
                        "resident_stopped",
                        "The vault's resident stopped.",
                    ))
                })?;

            let path = PathBuf::from(body.path.trim());
            let password = body.password;
            let payload = tokio::task::spawn_blocking(move || open_file(&path, &password))
                .await
                .map_err(|_| {
                    backup_refusal(BackupError::new(
                        503,
                        "resident_stopped",
                        "The vault's resident stopped.",
                    ))
                })?
                .map_err(backup_refusal)?;

            // Compare backup items against current Vault state to build the value-free preview.
            let (payload, summary) = resident
                .on_lane(move |resident| {
                    resident.with(|local| {
                        local.require_unlocked()?;
                        let existing = current_non_integration_items(resident, local)?;
                        let summary = preview_backup(&payload.items, &existing, &mut local.vault);
                        Ok((payload, summary))
                    })
                })
                .await
                .map_err(vault_refusal)?;

            let created_at = payload.created_at;
            let computer = payload.computer;
            let total = payload.items.len();

            let token = resident
                .backups
                .insert(payload.items, Instant::now())
                .map_err(backup_refusal)?;

            typed::<post_kuvo_vault_backup_open::Spec, 200>(OpenReply {
                token,
                created_at,
                computer,
                total,
                to_add: summary.to_add,
                already_in_vault: summary.already_in_vault,
                will_rename: summary.will_rename,
                only_here_count: summary.only_here_count,
                by_kind: summary.by_kind,
            })
        }
    });

    // POST kuvo/vault/backup/restore
    let r = resident.clone();
    routes.register::<post_kuvo_vault_backup_restore::Spec, _, _>(Access::Any, move |call| {
        let resident = r.clone();
        async move {
            if !on_this_computer(&call.request) {
                return Err(backup_refusal(BackupError::new(
                    403,
                    "local_only",
                    LOCAL_ONLY_MESSAGE,
                )));
            }
            let (request, verified) = (
                call.request.clone(),
                call.extension::<VerifiedVaultClient>().cloned(),
            );
            let by = resident
                .on_lane(move |resident| {
                    resident.with(|local| {
                        let by = local.client_as(&request, verified.as_ref())?;
                        local.require_unlocked()?;
                        Ok(by)
                    })
                })
                .await
                .map_err(vault_refusal)?;

            // A main computer older than `vault.run` would give each restored item its default
            // (My Bots) instead of its own permissions: said once, before anything is added, and
            // the opened backup kept to restore again.
            if let Some(fleet) = resident.fleet.get().filter(|fleet| fleet.managed())
                && let Some(name) = fleet.main_waiting_for_update().map_err(vault_refusal)?
            {
                return Err(backup_refusal(BackupError::new(
                    409,
                    "main_needs_update",
                    format!("{name} can take a restore once its Kuvo Code updates, which it does by itself. Restore again then."),
                )));
            }

            // Serialize restores so two concurrent restores never race on dedup or unique names.
            let _restore_guard = resident.backups.restore_lock.lock().await;

            let now = Instant::now();
            let Some(mut staged) = resident
                .backups
                .take(&call.body.token, now)
                .map_err(backup_refusal)?
            else {
                return Err(backup_refusal(BackupError::new(
                    410,
                    "token_expired",
                    TOKEN_EXPIRED_MESSAGE,
                )));
            };

            // Read current Vault inventory, candidate values for name-matched items,
            // and known bots/projects on this setup.
            let name_keys_in_backup: HashSet<(&'static str, String)> = staged
                .items
                .iter()
                .map(|item| (kind_key(item.kind), item.name.trim().to_lowercase()))
                .collect();

            let context = resident
                .on_lane(move |resident| {
                    resident.with(|local| {
                        local.require_unlocked()?;
                        let existing = current_non_integration_items(resident, local)?;
                        let mut candidate_values: HashMap<String, Values> = HashMap::new();
                        for item in &existing {
                            let key = (kind_key(item.kind), item.name.trim().to_lowercase());
                            if name_keys_in_backup.contains(&key)
                                && let Ok(values) = local.vault.values(&item.id)
                            {
                                candidate_values.insert(item.id.clone(), values);
                            }
                        }
                        let existing_bots = setup_bot_ids(resident, &local.bots);
                        let existing_projects = local_project_paths(&resident.broker.home);
                        Ok(RestoreContext {
                            existing,
                            candidate_values,
                            existing_bots,
                            existing_projects,
                        })
                    })
                })
                .await
                .map_err(vault_refusal)?;

            let mut matcher = LiveMatcher::new(context.existing, context.candidate_values);

            let mut added = Vec::new();
            let mut already_in_vault = Vec::new();
            let mut failed = Vec::new();

            for item in &staged.items {
                if let Some(matched_id) = matcher.find_existing(item) {
                    already_in_vault.push(ExistingRestoreItem {
                        id: matched_id,
                        name: item.name.clone(),
                        kind: item.kind,
                    });
                    continue;
                }

                let cleaned_original = one_line(&item.name, 120).trim().to_owned();
                let chosen_name = next_free_name(&item.name, &matcher.names);
                let renamed = chosen_name != cleaned_original;

                let given = build_add_payload(item, &chosen_name);
                let effective_grants = filter_grants_for_setup(
                    &item.grants,
                    &context.existing_bots,
                    &context.existing_projects,
                );
                match resident
                    .add_chosen(by.clone(), given, Some(effective_grants))
                    .await
                {
                    Ok(reply) => {
                        let Ok(saved) = serde_json::from_value::<Item>(reply["item"].clone())
                        else {
                            failed.push(FailedRestoreItem {
                                name: item.name.clone(),
                                kind: item.kind,
                                reason: format!("{} couldn't be verified after saving.", item.name),
                            });
                            continue;
                        };
                        matcher.record_added(&saved, &item.values);

                        added.push(AddedRestoreItem {
                            id: saved.id,
                            name: saved.name,
                            original_name: renamed.then(|| item.name.clone()),
                            kind: saved.kind,
                            renamed,
                            only_here: item.only_here,
                        });
                    }
                    Err(error) => {
                        failed.push(FailedRestoreItem {
                            name: item.name.clone(),
                            kind: item.kind,
                            reason: format!("{} couldn't be restored: {error}", item.name),
                        });
                    }
                }
            }

            // Immediately wipe and drop staged secrets once restore ran, unless literally
            // nothing succeeded and everything failed (so the caller can retry or forget).
            if added.is_empty() && already_in_vault.is_empty() && !failed.is_empty() {
                resident
                    .backups
                    .restore(call.body.token, staged, Instant::now());
            } else {
                staged.items.clear();
                drop(staged);
            }

            typed::<post_kuvo_vault_backup_restore::Spec, 200>(RestoreReply {
                added,
                already_in_vault,
                failed,
            })
        }
    });

    // POST kuvo/vault/backup/forget
    let r = resident.clone();
    routes.register::<post_kuvo_vault_backup_forget::Spec, _, _>(Access::Any, move |call| {
        let resident = r.clone();
        async move {
            if !on_this_computer(&call.request) {
                return Err(backup_refusal(BackupError::new(
                    403,
                    "local_only",
                    LOCAL_ONLY_MESSAGE,
                )));
            }
            verify_client_without_unlock(
                &resident,
                call.request.clone(),
                call.extension::<VerifiedVaultClient>().cloned(),
            )
            .await?;

            resident.backups.forget(&call.body.token, Instant::now());
            typed::<post_kuvo_vault_backup_forget::Spec, 200>(json!({}))
        }
    });
}

async fn verify_client_without_unlock(
    resident: &Arc<Resident>,
    request: DispatchRequest,
    verified: Option<VerifiedVaultClient>,
) -> Result<(), Refusal> {
    if verified.is_some() {
        return Ok(());
    }
    resident
        .block(move |local| {
            local
                .clients
                .client_without_unlock(&request, true)
                .map(drop)
                .ok_or_else(|| Error::refused(403, CLIENTS_ONLY))
        })
        .await
        .map_err(vault_refusal)
}

#[derive(PartialEq, Eq)]
struct FleetStamp {
    items: Vec<(String, Option<String>, u64)>,
    grants: Vec<(String, u64)>,
}

struct SnapshotStart {
    before_generations: BTreeMap<String, super::Generation>,
    before_fleet: Option<FleetStamp>,
    items: Vec<Item>,
    grants: Vec<Grant>,
    here_key: Option<String>,
    computer_name: Option<String>,
    computer_names: HashMap<String, String>,
}

fn snapshot_inventory(
    resident: &Resident,
    local: &mut super::routes::Local,
) -> super::Result<(Vec<Item>, Vec<Grant>, Option<FleetStamp>)> {
    if let Some(catalogue) = resident
        .fleet
        .get()
        .map(|fleet| fleet.catalogue())
        .transpose()?
        .flatten()
    {
        let mut items: Vec<Item> = catalogue
            .items
            .iter()
            .filter(|item| !item.integration_credential())
            .cloned()
            .collect();
        let mut grants = catalogue.grants.clone();
        // Include any unadopted local non-integration items too (matching Fleet::listed).
        if local.vault.made() {
            let local_items = local.vault.items()?;
            let mut local_only_ids = HashSet::new();
            for item in local_items {
                if !item.integration_credential() && !items.iter().any(|c| c.id == item.id) {
                    local_only_ids.insert(item.id.clone());
                    items.push(item);
                }
            }
            if !local_only_ids.is_empty() {
                for grant in local.vault.grants()? {
                    if local_only_ids.contains(&grant.item) {
                        grants.push(grant);
                    }
                }
            }
        }
        let stamp = FleetStamp {
            items: catalogue
                .items
                .iter()
                .map(|item| (item.id.clone(), item.revision.clone(), item.changed))
                .collect(),
            grants: catalogue
                .grants
                .iter()
                .map(|grant| (grant.item.clone(), grant.at))
                .collect(),
        };
        Ok((items, grants, Some(stamp)))
    } else if !local.vault.made() {
        Ok((Vec::new(), Vec::new(), None))
    } else {
        let items = local
            .vault
            .items()?
            .into_iter()
            .filter(|item| !item.integration_credential())
            .collect();
        let grants = local.vault.grants()?;
        Ok((items, grants, None))
    }
}

fn current_non_integration_items(
    resident: &Resident,
    local: &mut super::routes::Local,
) -> super::Result<Vec<Item>> {
    let (items, _, _) = snapshot_inventory(resident, local)?;
    Ok(items)
}

fn partition_local_and_excluded(
    items: Vec<Item>,
    here_key: Option<&str>,
    computer_names: &HashMap<String, String>,
) -> (Vec<Item>, Vec<ExcludedItem>) {
    let mut local_candidates = Vec::new();
    let mut excluded = Vec::new();
    for item in items {
        if let Some(holder) = item.only_on_computer.as_deref()
            && holder != "here"
            && Some(holder) != here_key
        {
            excluded.push(ExcludedItem {
                id: item.id,
                name: item.name,
                computer: computer_names.get(holder).cloned(),
            });
            continue;
        }
        local_candidates.push(item);
    }
    (local_candidates, excluded)
}

fn computer_directory(resident: &Resident) -> (Option<String>, Option<String>, HashMap<String, String>) {
    let mut names = HashMap::new();
    let mut here_key = None;
    let mut here_name = resident.computer_name();
    if let Some(peers) = resident.peers.get() {
        let view = peers.view();
        if let Some(here) = view.roster.here {
            let encoded = kuvo_wire::keys::encode(&here);
            if !view.roster.name.is_empty() {
                names.insert(encoded.clone(), view.roster.name.clone());
            }
            here_key = Some(encoded);
        }
        for member in &view.roster.members {
            if !member.name.is_empty() {
                names.insert(kuvo_wire::keys::encode(&member.key), member.name.clone());
            }
        }
    }
    if here_name.is_none() {
        here_name = resident.broker.machine.clone().or_else(|| {
            let link: kuvo_store::link::Link =
                kuvo_store::link::read(&resident.broker.home.join(kuvo_store::link::PATH))
                    .ok()??;
            link.name
        });
    }
    (here_key, here_name, names)
}

fn setup_bot_ids(resident: &Resident, bots_dir: &Path) -> HashSet<String> {
    let mut ids = HashSet::new();
    if let Ok(entries) = std::fs::read_dir(bots_dir) {
        for entry in entries.flatten() {
            if let Some(id) = entry.file_name().to_str()
                && super::identity::Bot::read(bots_dir, id).is_some()
            {
                ids.insert(id.to_owned());
            }
        }
    }
    if let Some(peers) = resident.peers.get() {
        let view = peers.view();
        for member in &view.roster.members {
            for agent in view.told_agents(&member.key) {
                if let Some(id) = agent.id.filter(|id| !id.is_empty()) {
                    ids.insert(id);
                }
            }
        }
    }
    ids
}

#[derive(Deserialize)]
struct ProjectEntry {
    directory: String,
    #[serde(default)]
    removed: Option<bool>,
}

fn local_project_paths(home: &Path) -> HashSet<PathBuf> {
    let mut paths = HashSet::new();
    if let Ok(Some(list)) =
        kuvo_store::projects::ProjectList::<ProjectEntry>::read(&home.join("box/projects.json"))
    {
        for project in list.projects {
            if project.removed == Some(true) || project.directory.is_empty() {
                continue;
            }
            paths.insert(super::identity::normalize(PathBuf::from(project.directory)));
        }
    }
    paths
}

struct PreviewSummary {
    to_add: usize,
    already_in_vault: usize,
    will_rename: usize,
    only_here_count: usize,
    by_kind: KindCounts,
}

fn preview_backup(
    backup_items: &[BackupItem],
    existing: &[Item],
    vault: &mut super::Vault,
) -> PreviewSummary {
    let existing_ids: HashSet<&str> = existing.iter().map(|i| i.id.as_str()).collect();
    let mut existing_login_keys = login_keys(existing);
    let mut existing_by_kind_name: HashMap<(&'static str, String), &str> = HashMap::new();
    let mut planned_names: HashSet<String> = HashSet::new();

    for item in existing {
        let lower = item.name.trim().to_lowercase();
        existing_by_kind_name.insert((kind_key(item.kind), lower.clone()), item.id.as_str());
        planned_names.insert(lower);
    }

    let mut value_cache: HashMap<String, Option<Values>> = HashMap::new();
    let mut summary = PreviewSummary {
        to_add: 0,
        already_in_vault: 0,
        will_rename: 0,
        only_here_count: 0,
        by_kind: KindCounts::default(),
    };

    for item in backup_items {
        let already = if existing_ids.contains(item.id.as_str()) {
            true
        } else if item.kind == Kind::Login && login_matches(item, &existing_login_keys) {
            true
        } else if let Some(&existing_id) =
            existing_by_kind_name.get(&(kind_key(item.kind), item.name.trim().to_lowercase()))
        {
            let existing_values = value_cache
                .entry(existing_id.to_owned())
                .or_insert_with(|| vault.values(existing_id).ok());
            existing_values
                .as_ref()
                .is_some_and(|vals| values_equal(vals, &item.values))
        } else {
            false
        };

        if already {
            summary.already_in_vault += 1;
            continue;
        }

        summary.to_add += 1;
        classify_kind(item, &mut summary.by_kind);
        if item.only_here {
            summary.only_here_count += 1;
        }
        let cleaned = one_line(&item.name, 120).trim().to_owned();
        let chosen = next_free_name(&item.name, &planned_names);
        if chosen != cleaned {
            summary.will_rename += 1;
        }
        planned_names.insert(chosen.to_lowercase());
        if item.kind == Kind::Login {
            let user_key = normalized_username(item.username.as_deref());
            for site in &item.sites {
                existing_login_keys.insert((canonical_site(site), user_key.clone()));
            }
        }
    }

    summary
}

struct RestoreContext {
    existing: Vec<Item>,
    candidate_values: HashMap<String, Values>,
    existing_bots: HashSet<String>,
    existing_projects: HashSet<PathBuf>,
}

/// Live duplicate & naming matcher used during `restore`.
/// Intentionally does NOT implement `Debug`.
struct LiveMatcher {
    ids: HashSet<String>,
    login_keys: HashMap<(String, String), String>,
    names: HashSet<String>,
    by_kind_name: HashMap<(&'static str, String), String>,
    values: HashMap<String, Values>,
}

impl LiveMatcher {
    fn new(existing: Vec<Item>, values: HashMap<String, Values>) -> Self {
        let mut ids = HashSet::with_capacity(existing.len());
        let mut login_keys = HashMap::new();
        let mut names = HashSet::with_capacity(existing.len());
        let mut by_kind_name = HashMap::with_capacity(existing.len());

        for item in existing {
            ids.insert(item.id.clone());
            let lower = item.name.trim().to_lowercase();
            names.insert(lower.clone());
            by_kind_name.insert((kind_key(item.kind), lower), item.id.clone());
            if item.kind == Kind::Login {
                let user_key = normalized_username(item.username.as_deref());
                for site in &item.sites {
                    login_keys
                        .entry((canonical_site(site), user_key.clone()))
                        .or_insert_with(|| item.id.clone());
                }
            }
        }

        Self {
            ids,
            login_keys,
            names,
            by_kind_name,
            values,
        }
    }

    fn find_existing(&self, item: &BackupItem) -> Option<String> {
        // 1. Same item id
        if self.ids.contains(&item.id) {
            return Some(item.id.clone());
        }
        // 2. Sign-in with same canonical site and normalized username
        if item.kind == Kind::Login {
            let user_key = normalized_username(item.username.as_deref());
            for site in &item.sites {
                if let Some(existing_id) =
                    self.login_keys.get(&(canonical_site(site), user_key.clone()))
                {
                    return Some(existing_id.clone());
                }
            }
        }
        // 3. Same kind, name, and exact values
        let lower = item.name.trim().to_lowercase();
        if let Some(existing_id) = self.by_kind_name.get(&(kind_key(item.kind), lower))
            && let Some(existing_values) = self.values.get(existing_id)
            && values_equal(existing_values, &item.values)
        {
            return Some(existing_id.clone());
        }
        None
    }

    fn record_added(&mut self, saved: &Item, item_values: &Values) {
        self.ids.insert(saved.id.clone());
        let lower = saved.name.trim().to_lowercase();
        self.names.insert(lower.clone());
        self.by_kind_name
            .insert((kind_key(saved.kind), lower), saved.id.clone());
        if saved.kind == Kind::Login {
            let user_key = normalized_username(saved.username.as_deref());
            for site in &saved.sites {
                self.login_keys
                    .entry((canonical_site(site), user_key.clone()))
                    .or_insert_with(|| saved.id.clone());
            }
        }
        // Keep a cloned Secret map so duplicate items inside the same backup also match rule 3.
        let mut cloned = Values::new();
        for (k, v) in item_values {
            cloned.insert(k.clone(), super::Secret::new(v.expose().to_owned()));
        }
        self.values.insert(saved.id.clone(), cloned);
    }
}

fn login_keys(items: &[Item]) -> HashSet<(String, String)> {
    let mut keys = HashSet::new();
    for item in items {
        if item.kind != Kind::Login {
            continue;
        }
        let user_key = normalized_username(item.username.as_deref());
        for site in &item.sites {
            keys.insert((canonical_site(site), user_key.clone()));
        }
    }
    keys
}

fn login_matches(item: &BackupItem, existing_keys: &HashSet<(String, String)>) -> bool {
    let user_key = normalized_username(item.username.as_deref());
    item.sites
        .iter()
        .any(|site| existing_keys.contains(&(canonical_site(site), user_key.clone())))
}

fn values_equal(a: &Values, b: &Values) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|(field, av)| {
        b.get(field)
            .is_some_and(|bv| bool::from(av.expose().as_bytes().ct_eq(bv.expose().as_bytes())))
    })
}

fn classify_kind(item: &BackupItem, counts: &mut KindCounts) {
    match item.kind {
        Kind::Login => counts.sign_ins += 1,
        Kind::Key => {
            if item.ssh_public_key.is_some() || item.values.contains_key("private_key") {
                counts.ssh_keys += 1;
            } else {
                counts.api_keys += 1;
            }
        }
        Kind::File => counts.files += 1,
        Kind::Note => counts.notes += 1,
    }
}

/// Next free item name without overwriting anything: `"Stripe"`, `"Stripe (2)"`, `"Stripe (3)"`, …
fn next_free_name(base: &str, existing: &HashSet<String>) -> String {
    let base = one_line(base, 120).trim().to_owned();
    let base = if base.is_empty() {
        "Untitled item".to_owned()
    } else {
        base
    };
    if !existing.contains(&base.to_lowercase()) {
        return base;
    }
    for n in 2..=100_000 {
        let suffix = format!(" ({n})");
        let candidate = append_within_limit(&base, &suffix, 120);
        if !existing.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    base
}

fn kind_key(kind: Kind) -> &'static str {
    match kind {
        Kind::Login => "login",
        Kind::Key => "key",
        Kind::File => "file",
        Kind::Note => "note",
    }
}

fn build_add_payload(item: &BackupItem, chosen_name: &str) -> Map<String, Value> {
    let mut given = Map::new();
    let kind_str = kind_key(item.kind);
    given.insert("kind".into(), json!(kind_str));
    given.insert("name".into(), json!(chosen_name));
    if !item.sites.is_empty() {
        given.insert("sites".into(), json!(item.sites));
    }
    if let Some(username) = &item.username {
        given.insert("username".into(), json!(username));
    }
    if item.kind == Kind::File
        && let Some(file_name) = &item.file_name
    {
        given.insert("fileName".into(), json!(file_name));
    }
    if item.kind == Kind::Note
        && let Some(readable) = item.readable
    {
        given.insert("readable".into(), json!(readable));
    }
    if item.kind == Kind::Login
        && let Some(sign_in_only) = item.sign_in_only
    {
        given.insert("signInOnly".into(), json!(sign_in_only));
    }
    if item.only_here {
        given.insert("onlyHere".into(), json!(true));
    }
    let values_map: Map<String, Value> = item
        .values
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.expose().to_owned())))
        .collect();
    given.insert("values".into(), Value::Object(values_map));
    given
}

fn filter_grants_for_setup(
    grants: &[BackupGrant],
    existing_bots: &HashSet<String>,
    existing_projects: &HashSet<PathBuf>,
) -> Vec<Choice> {
    let mut out: Vec<Choice> = Vec::new();
    for grant in grants {
        let normalized_who = match &grant.who {
            Who::Bots { bots: true } => Some(Who::Bots { bots: true }),
            Who::Everyone { everyone: true } => Some(Who::Everyone { everyone: true }),
            Who::Bots { bots: false } | Who::Everyone { everyone: false } => None,
            Who::Bot { bot } => {
                let valid_id = bot.strip_prefix("bot_").is_some_and(|rest| {
                    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric())
                });
                (valid_id && existing_bots.contains(bot)).then(|| Who::Bot { bot: bot.clone() })
            }
            Who::Project { project } => {
                let path = Path::new(project);
                if path.is_absolute() {
                    let normalized = super::identity::normalize(path.to_path_buf());
                    if existing_projects.contains(&normalized) {
                        normalized
                            .to_str()
                            .map(|p| Who::Project { project: p.to_owned() })
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };
        let Some(who) = normalized_who else {
            continue;
        };
        if let Some(choice) = out.iter_mut().find(|choice| choice.who == who) {
            if grant.how == How::Ask {
                choice.how = How::Ask;
            }
        } else {
            out.push(Choice { who, how: grant.how });
        }
    }
    out
}

fn save_last_backup(path: &Path, record: &LastBackup) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(record)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    kuvo_store::files::write_secret(path, &bytes)
}

fn read_last_backup(path: &Path) -> Option<LastBackup> {
    kuvo_store::files::read_state(path).ok().flatten()
}

/// Test-only hook invoked mid-backup (after reading values, before consistency check)
/// so tests can deterministically simulate the Vault changing while backed up.
#[cfg(test)]
type SnapshotHook = Box<dyn FnOnce(Arc<Resident>) + Send>;

/// What a test runs in the middle of one resident's backup (only that resident's: tests run side
/// by side, each with its own).
#[cfg(test)]
static SNAPSHOT_HOOK: std::sync::LazyLock<Mutex<Option<(usize, SnapshotHook)>>> =
    std::sync::LazyLock::new(|| Mutex::new(None));

#[cfg(test)]
pub(super) fn set_snapshot_hook(resident: &Arc<Resident>, hook: SnapshotHook) {
    *SNAPSHOT_HOOK.lock().unwrap() = Some((Arc::as_ptr(resident) as usize, hook));
}

#[cfg(test)]
async fn run_snapshot_hook(resident: &Arc<Resident>) {
    let hook = {
        let mut kept = SNAPSHOT_HOOK.lock().unwrap();
        match kept.take() {
            Some((of, hook)) if of == Arc::as_ptr(resident) as usize => Some(hook),
            other => {
                *kept = other;
                None
            }
        }
    };
    if let Some(hook) = hook {
        let r = resident.clone();
        let _ = tokio::task::spawn_blocking(move || hook(r)).await;
    }
}
