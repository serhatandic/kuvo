//! Import website sign-ins from a password manager's export file into the Vault.
//!
//! Three local-only routes (`read`, `add`, `forget`) implement a two-step preview
//! and pick flow:
//! 1. `POST kuvo/vault/import/read`: reads and parses the file on this computer,
//!    stages the logins only in zeroized memory under a short-lived token, and
//!    returns metadata without passwords.
//! 2. `POST kuvo/vault/import/add`: adds the chosen logins with the selected
//!    grants, reporting each success and per-item failure without letting one
//!    bad item stop the others. Drops and wipes the staged data on success.
//! 3. `POST kuvo/vault/import/forget`: immediately drops and wipes staged data.

mod csv;
mod formats;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use http::StatusCode;
use kuvo_protocol::routes::{
    post_kuvo_vault_import_add, post_kuvo_vault_import_forget, post_kuvo_vault_import_read,
};
use kuvo_server::{Access, Refusal, Registry};
use serde::Serialize;
use serde_json::{Map, Value, json};

use self::formats::{ImportError, LeftOutFields, ParsedLogin, SkippedCounts};
pub(super) use self::formats::canonical_site;
use super::{
    Error, How, Item, Kind, Secret, Who,
    activity::{Action, Entry},
    crypto,
    helper::millis,
    items::one_line,
    routes::{CLIENTS_ONLY, Resident, VerifiedVaultClient, on_this_computer, typed, who},
};

const LOCAL_ONLY_MESSAGE: &str = "Import files are read only on the computer where they live, never over the relay or SSH.";
const TOKEN_EXPIRED_MESSAGE: &str = "That import preview expired or was already finished; choose the file again to import more sign-ins.";
const STAGED_TTL: Duration = Duration::from_secs(600);
const MAX_STAGED: usize = 8;

/// In-memory staging store for parsed exports awaiting user selection.
///
/// Every password lives in `Secret` (`Zeroizing<String>`) and is wiped when
/// forgotten, consumed by a successful add, expired after 10 minutes, or when
/// the box stops and drops `Resident`.
pub(super) struct Imports {
    entries: Mutex<HashMap<String, StagedImport>>,
}

struct StagedImport {
    created_at: Instant,
    items: BTreeMap<String, StagedLogin>,
}

struct StagedLogin {
    name: String,
    sites: Vec<String>,
    had_app_uri: bool,
    username: Option<String>,
    password: Option<Secret>,
}

impl Imports {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(HashMap::new()),
        })
    }

    fn insert(
        self: &Arc<Self>,
        items: BTreeMap<String, StagedLogin>,
        now: Instant,
    ) -> Result<String, ImportError> {
        let token = new_token()?;
        {
            let mut map = self.entries.lock().map_err(|_| {
                ImportError::new(503, "resident_stopped", "The vault's resident stopped.")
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
                StagedImport {
                    created_at: now,
                    items,
                },
            );
        }
        // Also wipe automatically after TTL even if no further import route is called.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let weak: Weak<Self> = Arc::downgrade(self);
            let token_for_timer = token.clone();
            handle.spawn(async move {
                tokio::time::sleep(STAGED_TTL).await;
                if let Some(imports) = weak.upgrade()
                    && let Ok(mut map) = imports.entries.lock()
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

    fn take(&self, token: &str, now: Instant) -> Result<Option<StagedImport>, ImportError> {
        let mut map = self.entries.lock().map_err(|_| {
            ImportError::new(503, "resident_stopped", "The vault's resident stopped.")
        })?;
        evict_expired(&mut map, now);
        Ok(map.remove(token))
    }

    fn restore(&self, token: String, staged: StagedImport, now: Instant) {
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

fn evict_expired(map: &mut HashMap<String, StagedImport>, now: Instant) {
    map.retain(|_, entry| now.saturating_duration_since(entry.created_at) < STAGED_TTL);
}

fn new_token() -> Result<String, ImportError> {
    let random = crypto::random::<24>().map_err(|_| {
        ImportError::new(
            503,
            "random_failed",
            "Couldn't generate an import preview token.",
        )
    })?;
    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut token = String::with_capacity(28);
    token.push_str("imp_");
    for byte in random.iter() {
        token.push(char::from(alphabet[(byte % 36) as usize]));
    }
    Ok(token)
}

fn import_refusal(error: ImportError) -> Refusal {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_REQUEST);
    let mut body = Map::new();
    body.insert("message".into(), json!(error.message));
    body.insert("code".into(), json!(error.code));
    if let Some(source) = error.source {
        body.insert("source".into(), json!(source));
    }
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewItem {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    site: Option<String>,
    sites: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    already_in_vault: bool,
    duplicate_in_file: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadReply {
    token: String,
    source: &'static str,
    source_name: &'static str,
    format: &'static str,
    items: Vec<PreviewItem>,
    skipped: SkippedCounts,
    left_out_fields: LeftOutFields,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AddedItem {
    source_id: String,
    id: String,
    name: String,
    site: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FailedItem {
    source_id: String,
    name: String,
    reason: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AddReply {
    added: Vec<AddedItem>,
    failed: Vec<FailedItem>,
}

pub(super) fn register(resident: &Arc<Resident>, routes: &mut Registry) {
    // POST kuvo/vault/import/read
    let r = resident.clone();
    routes.register::<post_kuvo_vault_import_read::Spec, _, _>(Access::Any, move |call| {
        let resident = r.clone();
        async move {
            if !on_this_computer(&call.request) {
                return Err(import_refusal(ImportError::new(
                    403,
                    "local_only",
                    LOCAL_ONLY_MESSAGE,
                )));
            }
            let (request, verified) = (
                call.request.clone(),
                call.extension::<VerifiedVaultClient>().cloned(),
            );
            let existing = resident
                .on_lane(move |resident| {
                    resident.with(|local| {
                        local.client_as(&request, verified.as_ref())?;
                        local.require_unlocked()?;
                        current_items(resident, local)
                    })
                })
                .await
                .map_err(vault_refusal)?;

            let path = PathBuf::from(call.body.path.trim());
            let parsed = tokio::task::spawn_blocking(move || formats::read_file(&path))
                .await
                .map_err(|_| {
                    import_refusal(ImportError::new(
                        503,
                        "resident_stopped",
                        "The vault's resident stopped.",
                    ))
                })?
                .map_err(import_refusal)?;

            let existing_keys = login_keys(&existing);
            let mut seen_in_file: HashSet<(String, String)> = HashSet::new();
            let mut preview = Vec::with_capacity(parsed.logins.len());
            let mut staged = BTreeMap::new();

            for (index, login) in parsed.logins.into_iter().enumerate() {
                let id = format!("i_{}", index + 1);
                let user_key = normalized_username(login.username.as_deref());
                let already_in_vault = login.sites.iter().any(|site| {
                    existing_keys.contains(&(canonical_site(site), user_key.clone()))
                });
                let duplicate_in_file = !login.sites.is_empty()
                    && login.sites.iter().any(|site| {
                        seen_in_file.contains(&(canonical_site(site), user_key.clone()))
                    });
                for site in &login.sites {
                    seen_in_file.insert((canonical_site(site), user_key.clone()));
                }

                preview.push(PreviewItem {
                    id: id.clone(),
                    name: login.name.clone(),
                    site: login.sites.first().cloned(),
                    sites: login.sites.clone(),
                    username: login.username.clone(),
                    already_in_vault,
                    duplicate_in_file,
                });
                staged.insert(id, StagedLogin::from(login));
            }

            let token = resident
                .imports
                .insert(staged, Instant::now())
                .map_err(import_refusal)?;
            typed::<post_kuvo_vault_import_read::Spec, 200>(ReadReply {
                token,
                source: parsed.source.as_str(),
                source_name: parsed.source.display_name(),
                format: parsed.format.as_str(),
                items: preview,
                skipped: parsed.skipped,
                left_out_fields: parsed.left_out_fields,
            })
        }
    });

    // POST kuvo/vault/import/add
    let r = resident.clone();
    routes.register::<post_kuvo_vault_import_add::Spec, _, _>(Access::Any, move |call| {
        let resident = r.clone();
        async move {
            if !on_this_computer(&call.request) {
                return Err(import_refusal(ImportError::new(
                    403,
                    "local_only",
                    LOCAL_ONLY_MESSAGE,
                )));
            }
            if call.body.ids.is_empty() {
                return Err(import_refusal(ImportError::new(
                    400,
                    "no_selection",
                    "Choose at least one sign-in to add.",
                )));
            }
            let grants_who = parse_grant_targets(call.body.who.as_deref()).map_err(import_refusal)?;
            let how = if call.body.ask_first.unwrap_or(false) {
                How::Ask
            } else {
                How::Own
            };
            let only_here = call.body.only_here.unwrap_or(false);

            let (request, verified) = (
                call.request.clone(),
                call.extension::<VerifiedVaultClient>().cloned(),
            );
            let (by, existing) = resident
                .on_lane(move |resident| {
                    resident.with(|local| {
                        let by = local.client_as(&request, verified.as_ref())?;
                        local.require_unlocked()?;
                        let items = current_items(resident, local)?;
                        Ok((by, items))
                    })
                })
                .await
                .map_err(vault_refusal)?;

            let now = Instant::now();
            let Some(mut staged) = resident
                .imports
                .take(&call.body.token, now)
                .map_err(import_refusal)?
            else {
                return Err(import_refusal(ImportError::new(
                    410,
                    "token_expired",
                    TOKEN_EXPIRED_MESSAGE,
                )));
            };

            let mut existing_keys = login_keys(&existing);
            let mut existing_names: HashSet<String> = existing
                .iter()
                .map(|item| item.name.to_lowercase())
                .collect();

            let mut added = Vec::new();
            let mut failed = Vec::new();
            let mut seen_ids = HashSet::new();

            for source_id in call.body.ids {
                if !seen_ids.insert(source_id.clone()) {
                    continue;
                }
                let Some(login) = staged.items.get(&source_id) else {
                    failed.push(FailedItem {
                        source_id,
                        name: String::new(),
                        reason: "That sign-in wasn't in the file Kuvo read.".into(),
                    });
                    continue;
                };

                if let Some(reason) = validate_for_add(login, &existing_keys) {
                    failed.push(FailedItem {
                        source_id,
                        name: login.name.clone(),
                        reason,
                    });
                    continue;
                }

                let chosen_name =
                    unique_name(&login.name, login.username.as_deref(), &existing_names);
                let password = login
                    .password
                    .as_ref()
                    .expect("validated non-empty password")
                    .expose()
                    .to_owned();

                let mut given = Map::new();
                given.insert("kind".into(), json!("login"));
                given.insert("name".into(), json!(chosen_name));
                given.insert("sites".into(), json!(login.sites));
                if let Some(username) = &login.username {
                    given.insert("username".into(), json!(username));
                }
                if only_here {
                    given.insert("onlyHere".into(), json!(true));
                }
                given.insert("values".into(), json!({ "password": password }));

                match resident.add_item(by.clone(), given).await {
                    Ok(reply) => {
                        let Ok(item) = serde_json::from_value::<Item>(reply["item"].clone()) else {
                            failed.push(FailedItem {
                                source_id,
                                name: login.name.clone(),
                                reason: format!("{} couldn't be verified after saving.", login.name),
                            });
                            continue;
                        };
                        if let Err(error) = apply_grants(&resident, &item, &grants_who, how, &by).await {
                            failed.push(FailedItem {
                                source_id,
                                name: item.name.clone(),
                                reason: format!(
                                    "{} was added, but its permissions couldn't be updated: {error}",
                                    item.name
                                ),
                            });
                            existing_names.insert(item.name.to_lowercase());
                            let user_key = normalized_username(item.username.as_deref());
                            for site in &item.sites {
                                existing_keys.insert((canonical_site(site), user_key.clone()));
                            }
                            continue;
                        }
                        existing_names.insert(item.name.to_lowercase());
                        let user_key = normalized_username(item.username.as_deref());
                        for site in &item.sites {
                            existing_keys.insert((canonical_site(site), user_key.clone()));
                        }
                        let site = item
                            .sites
                            .first()
                            .cloned()
                            .or_else(|| login.sites.first().cloned())
                            .unwrap_or_default();
                        added.push(AddedItem {
                            source_id,
                            id: item.id,
                            name: item.name,
                            site,
                            username: item.username,
                        });
                    }
                    Err(error) => {
                        failed.push(FailedItem {
                            source_id,
                            name: login.name.clone(),
                            reason: format!("{} couldn't be added: {error}", login.name),
                        });
                    }
                }
            }

            // A successful add drops and wipes the staged import immediately.
            // If zero items were added, restore until forget or TTL so the user can adjust.
            if added.is_empty() {
                resident
                    .imports
                    .restore(call.body.token, staged, Instant::now());
            } else {
                // Explicitly remove entries so secrets drop before encoding reply.
                staged.items.clear();
                drop(staged);
            }

            typed::<post_kuvo_vault_import_add::Spec, 200>(AddReply { added, failed })
        }
    });

    // POST kuvo/vault/import/forget
    let r = resident.clone();
    routes.register::<post_kuvo_vault_import_forget::Spec, _, _>(Access::Any, move |call| {
        let resident = r.clone();
        async move {
            if !on_this_computer(&call.request) {
                return Err(import_refusal(ImportError::new(
                    403,
                    "local_only",
                    LOCAL_ONLY_MESSAGE,
                )));
            }
            let (request, verified) = (
                call.request.clone(),
                call.extension::<VerifiedVaultClient>().cloned(),
            );
            resident
                .block(move |local| local.client_as(&request, verified.as_ref()).map(drop))
                .await
                .map_err(vault_refusal)?;
            resident.imports.forget(&call.body.token, Instant::now());
            typed::<post_kuvo_vault_import_forget::Spec, 200>(json!({}))
        }
    });
}

impl From<ParsedLogin> for StagedLogin {
    fn from(login: ParsedLogin) -> Self {
        Self {
            name: login.name,
            sites: login.sites,
            had_app_uri: login.had_app_uri,
            username: login.username,
            password: login.password,
        }
    }
}

fn current_items(resident: &Resident, local: &mut super::routes::Local) -> super::Result<Vec<Item>> {
    let items = if let Some(catalogue) = resident
        .fleet
        .get()
        .map(|fleet| fleet.catalogue())
        .transpose()?
        .flatten()
    {
        catalogue.items
    } else {
        local.vault.items()?
    };
    Ok(items
        .into_iter()
        .filter(|item| !item.integration_credential())
        .collect())
}

pub(super) fn normalized_username(username: Option<&str>) -> String {
    username
        .map(|u| u.trim().to_lowercase())
        .unwrap_or_default()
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

fn validate_for_add(
    login: &StagedLogin,
    existing_keys: &HashSet<(String, String)>,
) -> Option<String> {
    if login.sites.is_empty() {
        return Some(if login.had_app_uri {
            format!("{} has only an app address, not a website.", login.name)
        } else {
            format!("{} has no website address in it.", login.name)
        });
    }
    let Some(password) = login.password.as_ref() else {
        return Some(format!("{} has no password in it.", login.name));
    };
    let len = password.expose().encode_utf16().count();
    if len < 4 {
        return Some(format!(
            "{} has a password shorter than 4 characters.",
            login.name
        ));
    }
    if len > 1_000_000 {
        return Some(format!(
            "{} has a password that is too large to save.",
            login.name
        ));
    }
    let user_key = normalized_username(login.username.as_deref());
    if login
        .sites
        .iter()
        .any(|site| existing_keys.contains(&(canonical_site(site), user_key.clone())))
    {
        return Some(format!("{} is already in your Vault.", login.name));
    }
    None
}

fn unique_name(base: &str, username: Option<&str>, existing: &HashSet<String>) -> String {
    let base = one_line(base, 120).trim().to_owned();
    let base = if base.is_empty() {
        "Untitled sign-in".to_owned()
    } else {
        base
    };
    if !existing.contains(&base.to_lowercase()) {
        return base;
    }
    if let Some(user) = username.map(str::trim).filter(|u| !u.is_empty()) {
        let suffix = format!(" ({user})");
        let candidate = append_within_limit(&base, &suffix, 120);
        if !existing.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    for n in 2..=10_000 {
        let suffix = format!(" ({n})");
        let candidate = append_within_limit(&base, &suffix, 120);
        if !existing.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    base
}

pub(super) fn append_within_limit(base: &str, suffix: &str, limit: usize) -> String {
    let suffix_len = suffix.chars().count();
    let max_base = limit.saturating_sub(suffix_len);
    let prefix: String = base.chars().take(max_base).collect();
    format!("{}{suffix}", prefix.trim_end())
}

fn parse_grant_targets<T: Serialize>(list: Option<&[T]>) -> Result<Vec<Who>, ImportError> {
    let Some(list) = list else {
        return Ok(vec![Who::Bots { bots: true }]);
    };
    let mut targets = Vec::new();
    for entry in list {
        let value = serde_json::to_value(entry).map_err(|_| {
            ImportError::new(
                400,
                "invalid_grant",
                "Choose who may use the imported sign-ins: My Bots, specific bots or projects, or nobody.",
            )
        })?;
        // Each `who` object must specify exactly one valid target.
        let Some(obj) = value.as_object() else {
            return Err(ImportError::new(
                400,
                "invalid_grant",
                "Choose who may use the imported sign-ins: My Bots, specific bots or projects, or nobody.",
            ));
        };
        let active_keys = obj.values().filter(|v| !v.is_null()).count();
        if active_keys != 1 {
            return Err(ImportError::new(
                400,
                "invalid_grant",
                "Choose who may use the imported sign-ins: My Bots, specific bots or projects, or nobody.",
            ));
        }
        let parsed = who(&value).ok_or_else(|| {
            ImportError::new(
                400,
                "invalid_grant",
                "Choose who may use the imported sign-ins: My Bots, specific bots or projects, or nobody.",
            )
        })?;
        if !targets.contains(&parsed) {
            targets.push(parsed);
        }
    }
    Ok(targets)
}

async fn apply_grants(
    resident: &Arc<Resident>,
    item: &Item,
    targets: &[Who],
    how: How,
    by: &str,
) -> super::Result<()> {
    let default_bots = Who::Bots { bots: true };
    if targets.len() == 1 && targets[0] == default_bots && how == How::Own {
        // `add_item` already installed the default `{ bots: true, how: "own" }` grant.
        return Ok(());
    }
    let how_str = match how {
        How::Own => "own",
        How::Ask => "ask",
    };
    let now = millis();
    if targets.is_empty() {
        let entry = Entry::client(Action::Ungranted, Some(item), None, None, by.to_owned(), now)?;
        resident
            .keep_grant_with_scope(&item.id, default_bots, None, now, vec![entry], false)
            .await?;
        return Ok(());
    }

    let keep_bots = targets.contains(&default_bots);
    let mut replaced_broad = keep_bots;

    // Apply scoped grants first so the first one atomically retires the default broad grant.
    for target in targets
        .iter()
        .filter(|w| matches!(w, Who::Bot { .. } | Who::Project { .. }))
    {
        let replace_scope = !replaced_broad;
        replaced_broad = true;
        let bot = if let Who::Bot { bot } = target {
            Some(bot.clone())
        } else {
            None
        };
        let entry = Entry::client(
            Action::Granted,
            Some(item),
            bot,
            Some(how_str.to_owned()),
            by.to_owned(),
            now,
        )?;
        resident
            .keep_grant_with_scope(
                &item.id,
                target.clone(),
                Some(how),
                now,
                vec![entry],
                replace_scope,
            )
            .await?;
    }

    // Apply broad grants (`bots` or `everyone`).
    for target in targets
        .iter()
        .filter(|w| !matches!(w, Who::Bot { .. } | Who::Project { .. }))
    {
        if *target == default_bots && how == How::Own {
            continue;
        }
        let entry = Entry::client(
            Action::Granted,
            Some(item),
            None,
            Some(how_str.to_owned()),
            by.to_owned(),
            now,
        )?;
        resident
            .keep_grant_with_scope(&item.id, target.clone(), Some(how), now, vec![entry], false)
            .await?;
    }

    // If `bots` wasn't requested and no scoped grant retired it (e.g., `everyone` only), remove it.
    if !replaced_broad {
        let entry = Entry::client(Action::Ungranted, Some(item), None, None, by.to_owned(), now)?;
        resident
            .keep_grant_with_scope(&item.id, default_bots, None, now, vec![entry], false)
            .await?;
    }
    Ok(())
}
