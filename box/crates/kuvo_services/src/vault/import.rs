//! Import items from a password manager's export file into the Vault.
//!
//! Three local-only routes (`read`, `add`, `forget`) implement a two-step preview
//! and pick flow:
//! 1. `POST kuvo/vault/import/read`: reads and parses the file on this computer,
//!    stages items only in zeroized memory under a short-lived token, and
//!    returns metadata without values.
//! 2. `POST kuvo/vault/import/add`: adds the chosen items with the selected
//!    grants (written with each item, never after it), reporting each success and per-item failure without letting one
//!    bad item stop the others. Drops and wipes the staged data on success.
//! 3. `POST kuvo/vault/import/forget`: immediately drops and wipes staged data.

mod csv;
pub(super) mod formats;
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

pub(super) use self::formats::canonical_site;
use self::formats::{ImportError, LeftOutFields, ParsedLogin, SkippedCounts};
use super::{
    Error, How, Item, Kind, Secret, Who, crypto,
    items::one_line,
    routes::{CLIENTS_ONLY, Resident, VerifiedVaultClient, on_this_computer, typed, who},
    store::Choice,
};

const LOCAL_ONLY_MESSAGE: &str =
    "Import files are read only on the computer where they live, never over the relay or SSH.";
const TOKEN_EXPIRED_MESSAGE: &str = "That import preview expired or was already finished; choose the file again to import more items.";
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
    extra: Option<formats::ExtraItem>,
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
        // An encrypted export: the app it's from, and how to export one that works, in its words.
        if let Some((name, line)) = export_help(source).filter(|_| error.code == "encrypted_export")
        {
            body.insert("sourceName".into(), json!(name));
            body.insert(
                "help".into(),
                json!({ "title": format!("How to export one from {name}"), "line": line }),
            );
        }
    }
    Refusal::json(status, Value::Object(body))
}

/// The app an export is from, by name, and how to export one Kuvo can read, in that app's words.
fn export_help(source: &str) -> Option<(&'static str, &'static str)> {
    match source {
        "bitwarden" => Some((
            "Bitwarden",
            "Open Tools › Export Vault, choose .json (not .json (Encrypted)), and export again. Kuvo will offer to trash the file right after importing.",
        )),
        "proton-pass" => Some((
            "Proton Pass",
            "Open Settings › Export, turn off Encrypt with PGP, and export again. Kuvo will offer to trash the file right after importing.",
        )),
        _ => None,
    }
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
    kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sign_in_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    readable: Option<bool>,
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    site: Option<String>,
    sites: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    already_in_vault: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    name_conflict: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    credential_conflict: Option<bool>,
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
            resident
                .block(move |local| {
                    local.client_as(&request, verified.as_ref())?;
                    local.require_unlocked()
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

            let bitwarden_json = parsed.source == formats::Source::Bitwarden
                && parsed.format == formats::Format::Json;
            let (parsed, exact, existing) = resident
                .on_lane(move |r| {
                    r.with(|local| {
                        let mut exact = HashSet::new();
                        let current = local.vault.items()?;
                        let by_name: HashMap<_, _> =
                            current.iter().map(|i| (i.name.as_str(), i)).collect();
                        let mut by_login: HashMap<_, Vec<_>> = HashMap::new();
                        if bitwarden_json {
                            for item in current.iter().filter(|i| i.kind == Kind::Login) {
                                by_login
                                    .entry((exact_sites(&item.sites), item.username.clone()))
                                    .or_default()
                                    .push(item);
                            }
                        }
                        for (index, login) in parsed.logins.iter().enumerate() {
                            let Some(extra) = &login.extra else {
                                if bitwarden_json && let Some(password) = login.password.as_ref() {
                                    for item in by_login
                                        .get(&(exact_sites(&login.sites), login.username.clone()))
                                        .into_iter()
                                        .flatten()
                                    {
                                        let values = local.vault.values(&item.id)?;
                                        if values
                                            .get("password")
                                            .is_some_and(|v| v.expose() == password.expose())
                                        {
                                            exact.insert(index);
                                            break;
                                        }
                                    }
                                }
                                continue;
                            };
                            let Some(item) = by_name.get(login.name.as_str()).filter(|i| {
                                i.kind == extra.kind
                                    && i.sites == login.sites
                                    && i.username == login.username
                                    && i.readable == extra.readable
                                    && i.sign_in_only == extra.sign_in_only
                            }) else {
                                continue;
                            };
                            let values = local.vault.values(&item.id)?;
                            if values.len() == extra.values.len()
                                && values.iter().all(|(k, v)| {
                                    extra
                                        .values
                                        .get(k)
                                        .is_some_and(|other| other.expose() == v.expose())
                                })
                            {
                                exact.insert(index);
                            }
                        }
                        let existing = current_items(r, local)?;
                        Ok((parsed, exact, existing))
                    })
                })
                .await
                .map_err(vault_refusal)?;
            let existing_keys = login_keys(&existing);
            let existing_names: HashSet<_> =
                existing.iter().map(|i| i.name.to_lowercase()).collect();
            let fingerprint_key = crypto::random::<32>().map_err(vault_refusal)?;
            let mut seen_fingerprints = HashSet::new();
            let mut seen_names = HashSet::new();
            let mut seen_in_file: HashSet<(String, String)> = HashSet::new();
            let mut preview = Vec::with_capacity(parsed.logins.len());
            let mut staged: BTreeMap<String, StagedLogin> = BTreeMap::new();

            for (index, login) in parsed.logins.into_iter().enumerate() {
                let id = format!("i_{}", index + 1);
                let user_key = normalized_username(login.username.as_deref());
                let matches_existing = login
                    .sites
                    .iter()
                    .any(|site| existing_keys.contains(&(canonical_site(site), user_key.clone())));
                let matches_file = login
                    .sites
                    .iter()
                    .any(|site| seen_in_file.contains(&(canonical_site(site), user_key.clone())));
                let already_in_vault = if login.extra.is_some() || bitwarden_json {
                    exact.contains(&index)
                } else {
                    matches_existing
                };
                let name_conflict = login.extra.as_ref().map(|_| {
                    let repeated_name = !seen_names.insert(login.name.to_lowercase());
                    !already_in_vault
                        && (existing_names.contains(&login.name.to_lowercase()) || repeated_name)
                });
                let duplicate_in_file = if login.extra.is_some() {
                    false
                } else if bitwarden_json {
                    !login.sites.is_empty()
                        && login.password.as_ref().is_some_and(|password| {
                            // A per-preview ephemeral key avoids keeping a second
                            // plaintext copy or a reusable password digest.
                            let fingerprint =
                                crypto::hmac(&fingerprint_key[..], &[password.expose().as_bytes()]);
                            !seen_fingerprints.insert((
                                exact_sites(&login.sites),
                                login.username.clone(),
                                *fingerprint,
                            ))
                        })
                } else {
                    matches_file
                };
                let credential_conflict = (bitwarden_json && login.extra.is_none()).then_some(
                    (matches_existing && !already_in_vault) || (matches_file && !duplicate_in_file),
                );
                for site in &login.sites {
                    seen_in_file.insert((canonical_site(site), user_key.clone()));
                }

                let kind = login.extra.as_ref().map(|e| e.kind).unwrap_or(Kind::Login);
                preview.push(PreviewItem {
                    kind,
                    sign_in_only: (kind == Kind::Login)
                        .then(|| login.extra.as_ref().and_then(|e| e.sign_in_only) != Some(false)),
                    readable: (kind == Kind::Note)
                        .then(|| login.extra.as_ref().and_then(|e| e.readable) == Some(true)),
                    source_kind: login.extra.as_ref().and_then(|e| e.source_kind),
                    id: id.clone(),
                    name: login.name.clone(),
                    site: login.sites.first().cloned(),
                    sites: login.sites.clone(),
                    username: login.username.clone(),
                    already_in_vault,
                    name_conflict,
                    credential_conflict,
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
                    "Choose at least one item to add.",
                )));
            }
            let how = if call.body.ask_first.unwrap_or(false) {
                How::Ask
            } else {
                How::Own
            };
            let chosen: Vec<Choice> = parse_grant_targets(call.body.who.as_deref())
                .map_err(import_refusal)?
                .into_iter()
                .map(|who| Choice { who, how })
                .collect();
            let only_here = call.body.only_here.unwrap_or(false);
            let bots: Vec<String> = chosen.iter().filter_map(|choice| match &choice.who { Who::Bot { bot } => Some(bot.clone()), _ => None }).collect();

            let (request, verified) = (
                call.request.clone(),
                call.extension::<VerifiedVaultClient>().cloned(),
            );
            let (by, existing, refusal) = resident
                .on_lane(move |resident| {
                    resident.with(|local| {
                        let by = local.client_as(&request, verified.as_ref())?;
                        local.require_unlocked()?;
                        let items = current_items(resident, local)?;
                        let refusal = bots.iter().find_map(|bot| cant_be_given(resident, local, bot, only_here));
                        Ok((by, items, refusal))
                    })
                })
                .await
                .map_err(vault_refusal)?;
            // (What was read stays, to pick again.)
            if let Some(refusal) = refusal {
                return Err(import_refusal(refusal));
            }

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
            let mut ready = Vec::new();
            let mut numbers: HashMap<&str, usize> = HashMap::new();

            for source_id in call.body.ids {
                if !seen_ids.insert(source_id.clone()) {
                    continue;
                }
                let Some(login) = staged.items.get(&source_id) else {
                    failed.push(FailedItem {
                        source_id,
                        name: String::new(),
                        reason: "That item wasn't in the file Kuvo read.".into(),
                    });
                    continue;
                };

                let given = if let Some(extra) = &login.extra {
                    if existing_names.contains(&login.name.to_lowercase()) {
                        failed.push(FailedItem {source_id,name:login.name.clone(),reason:"An item with that name is already in your Vault. Nothing was overwritten.".into()});
                        continue;
                    }
                    // The regular add normalizes names and usernames. Refuse instead
                    // of silently altering any value from the export.
                    if login.name.is_empty() || login.name != one_line(&login.name,120).trim() || login.username.as_ref().is_some_and(|u|u.is_empty() || u != one_line(u,200).trim()) || login.sites.iter().any(|site|super::items::site_of(site).as_deref()!=Some(site.as_str())) {
                        failed.push(FailedItem {source_id,name:login.name.clone(),reason:"The name or username cannot be kept exactly in Kuvo.".into()});
                        continue;
                    }
                    let mut given = json!({"kind":extra.kind,"name":login.name,"sites":login.sites,"username":login.username,
                        "values":extra.values.iter().map(|(k,v)|(k,v.expose())).collect::<BTreeMap<_,_>>(),"onlyHere":only_here}).as_object().unwrap().clone();
                    if let Some(readable)=extra.readable {given.insert("readable".into(),json!(readable));}
                    if let Some(sign_in_only)=extra.sign_in_only {given.insert("signInOnly".into(),json!(sign_in_only));}
                    given
                } else {
                    if let Some(reason) = validate_for_add(login, &existing_keys) {
                        failed.push(FailedItem {source_id,name:login.name.clone(),reason});
                        continue;
                    }
                    let chosen_name = numbered_name(&login.name, login.username.as_deref(), &existing_names, numbers.entry(&login.name).or_insert(2));
                    let password = login.password.as_ref().expect("validated non-empty password").expose();
                    json!({"kind":"login","name":chosen_name,"sites":login.sites,"username":login.username,
                        "values":{"password":password},"onlyHere":only_here}).as_object().unwrap().clone()
                };

                existing_names.insert(given["name"].as_str().unwrap_or_default().to_lowercase());
                let user_key = normalized_username(login.username.as_deref());
                existing_keys.extend(login.sites.iter().map(|site| (canonical_site(site), user_key.clone())));
                ready.push((source_id, given));
            }

            // Who may use it goes with the add itself, so it's never open to more bots than chosen,
            // not even for a moment (never added for My Bots, then narrowed).
            let mut results = Vec::with_capacity(ready.len());
            let (sources, given): (Vec<_>, Vec<_>) = ready.into_iter().unzip();
            let mut given = given.into_iter().peekable();
            while given.peek().is_some() {
                let (mut some, mut bytes) = (Vec::new(), 0);
                while some.len() < super::copies::MOST_AT_ONCE
                    && bytes < super::copies::BYTES_AT_ONCE
                    && let Some(given) = given.next()
                {
                    bytes += 600 + given["values"].as_object().map_or(0, |values| values.values().filter_map(Value::as_str).map(str::len).sum::<usize>());
                    some.push((given, Some(chosen.clone())));
                }
                results.extend(resident.add_many(by.clone(), some).await);
            }
            for (source_id, result) in sources.into_iter().zip(results) {
                let Some(login) = staged.items.get(&source_id) else { continue };
                match result {
                    Ok(item) => {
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
                            reason: match error.status {
                                503 => format!("{} isn’t added yet: {error}", login.name),
                                _ => format!("{} couldn't be added: {error}", login.name),
                            },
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
            extra: login.extra,
            name: login.name,
            sites: login.sites,
            had_app_uri: login.had_app_uri,
            username: login.username,
            password: login.password,
        }
    }
}

fn current_items(
    resident: &Resident,
    local: &mut super::routes::Local,
) -> super::Result<Vec<Item>> {
    let local_items = local.vault.items()?;
    let catalogue = resident
        .fleet
        .get()
        .map(|fleet| fleet.catalogue())
        .transpose()?
        .flatten();
    // (None: the setup has no list yet. The first import starts it, and its main checks every name.)
    let mut items = catalogue.map(|c| c.items.clone()).unwrap_or_default();
    let listed: HashSet<String> = items.iter().map(|item| item.id.clone()).collect();
    items.extend(local_items.into_iter().filter(|item| !listed.contains(&item.id)));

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

fn exact_sites(sites: &[String]) -> Vec<String> {
    let mut sites = sites.to_vec();
    sites.sort_unstable();
    sites.dedup();
    sites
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
        return Some(format!(
            "A sign-in for this website and username is already in your Vault. Nothing was overwritten: {}.",
            login.name
        ));
    }
    None
}

pub(super) fn unique_name(base: &str, username: Option<&str>, existing: &HashSet<String>) -> String {
    numbered_name(base, username, existing, &mut 2)
}

/// The same for one of many: `next` is the number after the last one the same name got.
fn numbered_name(base: &str, username: Option<&str>, existing: &HashSet<String>, next: &mut usize) -> String {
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
    // Distinct suffixes: one more candidate than there are taken names must fit.
    for n in *next..=existing.len() + 2 {
        let suffix = format!(" ({n})");
        let candidate = append_within_limit(&base, &suffix, 120);
        if !existing.contains(&candidate.to_lowercase()) {
            *next = n + 1;
            return candidate;
        }
    }
    unreachable!("more candidates than names")
}

pub(super) fn append_within_limit(base: &str, suffix: &str, limit: usize) -> String {
    let suffix_len = suffix.chars().count();
    let max_base = limit.saturating_sub(suffix_len);
    let prefix: String = base.chars().take(max_base).collect();
    format!("{}{suffix}", prefix.trim_end())
}

/// Why bot `id` can't be given what's imported: no computer has it (or that can't be told now), or
/// it lives on another one and the items stay only here.
fn cant_be_given(resident: &Resident, local: &super::routes::Local, id: &str, only_here: bool) -> Option<ImportError> {
    if local.bot_here(id) {
        return None;
    }
    let view = resident.peers.get().map(|peers| (peers.view(), peers.now()));
    let there = view.as_ref().and_then(|(view, now)| {
        let told = view.bots_told(*now);
        told.iter().find(|told| told.bots.iter().any(|bot| bot.id.as_deref() == Some(id))).map(|told| told.computer.name.clone())
    });
    match there {
        Some(computer) if only_here => Some(ImportError::new(400, "bot_elsewhere", format!("That bot lives on {computer}, so it can’t use what’s kept only here."))),
        Some(_) => None,
        None if view.is_some_and(|(view, _)| !view.pending_bots().is_empty()) => Some(ImportError::new(503, "bots_unknown",
            "Another computer hasn’t said yet which bots it has, so Kuvo can’t check the bot you picked. Try again in a moment.")),
        None => Some(ImportError::new(400, "bot_gone", "The bot you picked isn’t there any more. Pick again, or choose Nobody for Now.")),
    }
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
