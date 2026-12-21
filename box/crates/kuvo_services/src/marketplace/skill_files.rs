//! The signed installation list names files by content. Exchange only the
//! missing digests via the same bounded peer acts and byte pages as Library.
//! Group small files to avoid a relay round trip per path.
use super::*;
use crate::library::peers::{BYTE_CHUNK, peer_bytes};
use kuvo_setup::marketplace_data::blobs;
use kuvo_store::skills::{SKILL_BYTES, SKILL_FILES};
use std::collections::BTreeMap;

type Files = BTreeMap<String, usize>;
type Reply = (u16, Value);
fn invalid() -> Reply {
    no(
        409,
        "The skill files changed or couldn’t be verified. Try again.",
    )
}

fn pages(files: Files) -> Vec<Files> {
    let mut groups = Vec::new();
    let mut group = Files::new();
    let mut bytes = 0usize;
    for (hash, size) in files {
        if !group.is_empty() && (bytes + size > BYTE_CHUNK || group.len() >= SKILL_FILES) {
            groups.push(std::mem::take(&mut group));
            bytes = 0;
        }
        group.insert(hash, size);
        bytes += size;
    }
    if !group.is_empty() {
        groups.push(group);
    }
    groups
}

fn collect(home: &Path, files: &Files) -> Result<Vec<u8>, Reply> {
    let mut data = Vec::new();
    for (hash, size) in files {
        if *size > SKILL_BYTES - data.len() {
            return Err(invalid());
        }
        data.extend(blobs::read(home, hash, *size).ok_or_else(invalid)?);
    }
    Ok(data)
}

fn unpack(home: &Path, files: &Files, data: &[u8]) -> Result<(), Reply> {
    let mut remaining = data;
    for (hash, size) in files {
        let (bytes, rest) = remaining.split_at_checked(*size).ok_or_else(invalid)?;
        blobs::put(home, hash, bytes).map_err(|_| invalid())?;
        remaining = rest;
    }
    if !remaining.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

fn append(bytes: &mut Vec<u8>, page: &Value, expected: usize) -> Result<bool, Reply> {
    let data = STANDARD
        .decode(page["data"].as_str().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    if data.len() > BYTE_CHUNK || bytes.len() + data.len() > expected {
        return Err(invalid());
    }
    bytes.extend_from_slice(&data);
    if bytes.len() == expected
        && page["nextOffset"].is_null()
        && page["digest"] == sha256_hex(bytes)
    {
        Ok(true)
    } else if !data.is_empty()
        && page["nextOffset"].as_u64() == Some(bytes.len() as u64)
        && bytes.len() < expected
    {
        Ok(false)
    } else {
        Err(invalid())
    }
}

impl MarketplaceService {
    pub(super) async fn accept_files(&self, key: &str, snapshot: Value) -> Result<(), Reply> {
        let _transfer = self.installations.transfer.lock().await;
        let setup = self.installations.setup_handle().ok_or_else(invalid)?;
        let before = setup.marketplace_setup().ok_or_else(invalid)?;
        if before.primary != key {
            return Err(invalid());
        }
        let doc = setup.snapshot_files(&snapshot).map_err(|_| invalid())?;
        // A member that already has the inline revision needn't download it.
        if let Some(previous) = before.value.as_ref()
            && !blobs::has_refs(previous)
            && let Ok(state) = blobs::load(&self.home, Some(previous))
        {
            let _ = blobs::store(&self.home, &state);
        }
        let mut missing = blobs::references(&doc);
        missing.retain(|hash, size| blobs::read(&self.home, hash, *size).is_none());
        for files in pages(missing) {
            let mut bytes = Vec::new();
            loop {
                let (status, page) = self
                    .peers
                    .forward(
                        key,
                        PeerAct {
                            method: "GET".into(),
                            item: "skill-files".into(),
                            body: json!({"files": files, "offset":bytes.len()}),
                        },
                    )
                    .await;
                if status != 200 {
                    return Err((status, page));
                }
                if append(&mut bytes, &page, files.values().sum())? {
                    break;
                }
            }
            unpack(&self.home, &files, &bytes)?;
        }
        self.installations
            .accept_snapshot(snapshot)
            .await
            .map_err(|_| invalid())?;
        let current = setup.marketplace_setup().ok_or_else(invalid)?;
        let state = kuvo_setup::marketplace_data::parse_installations(current.value.as_ref())
            .map_err(|_| invalid())?;
        self.installations
            .retire_files(before.value.as_ref(), &state);
        Ok(())
    }

    pub(super) fn files_for_peer(&self, act: &PeerAct) -> Result<Value, Reply> {
        let setup = self
            .installations
            .setup_state()
            .filter(|s| s.main_here)
            .ok_or_else(invalid)?;
        let files: Files =
            serde_json::from_value(act.body["files"].clone()).map_err(|_| invalid())?;
        if files.is_empty()
            || files.len() > SKILL_FILES
            || files.keys().any(|h| !blobs::valid_digest(h))
        {
            return Err(invalid());
        }
        let total = files
            .values()
            .try_fold(0usize, |n, size| n.checked_add(*size))
            .filter(|n| *n <= SKILL_BYTES)
            .ok_or_else(invalid)?;
        if act.method == "GET" {
            let live = blobs::references(&setup.value.unwrap_or_default());
            if !files.iter().all(|(hash, n)| live.get(hash) == Some(n)) {
                return Err(invalid());
            }
            if act.body["offset"]
                .as_u64()
                .is_none_or(|offset| offset > total as u64)
            {
                return Err(invalid());
            }
            let (status, page) = peer_bytes(
                "application/octet-stream",
                collect(&self.home, &files)?,
                act.body.as_object(),
            );
            return if status == 200 {
                Ok(page)
            } else {
                Err((status, page))
            };
        }
        if act.method != "POST" {
            return Err(invalid());
        }
        // Keep unfinished uploads in memory only. A retry starts at offset zero.
        let mut uploads = self.uploads.lock().unwrap();
        let hash = act.body["digest"]
            .as_str()
            .filter(|h| blobs::valid_digest(h))
            .ok_or_else(invalid)?;
        let offset = act.body["offset"].as_u64().ok_or_else(invalid)?;
        if offset == 0 {
            uploads.remove(hash);
            if uploads.len() >= 2 {
                uploads.clear();
            }
        } else if !uploads.contains_key(hash) {
            return Err(invalid());
        }
        let bytes = uploads.entry(hash.to_owned()).or_default();
        if bytes.len() as u64 != offset {
            return Err(invalid());
        }
        if append(bytes, &act.body, total)? {
            let bytes = uploads.remove(hash).unwrap();
            drop(uploads);
            unpack(&self.home, &files, &bytes)?;
        }
        Ok(json!({}))
    }

    pub(super) async fn send_files(
        &self,
        key: &str,
        name: &str,
        value: &mut Value,
        github: bool,
    ) -> Result<(), Reply> {
        let mut files: Vec<SkillFile> =
            serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        if !crate::skills::store::valid_skill_files(&files) {
            return Err(invalid());
        }
        let wanted: Vec<_> = files.iter().map(|f| &f.sha256).collect();
        let (status, answer) = self
            .peers
            .forward(
                key,
                PeerAct {
                    method: "GET".into(),
                    item: "large-skills".into(),
                    body: json!({"wanted":wanted}),
                },
            )
            .await;
        if status == 404 || (status == 200 && answer["skillFiles"] != true) {
            if !kuvo_setup::marketplace_data::needs_large_files(value)
                || (github
                    && answer["largeSkills"] == true
                    && kuvo_setup::marketplace_data::valid_files(
                        &files,
                        kuvo_setup::marketplace_data::GITHUB_FILES,
                        kuvo_setup::marketplace_data::GITHUB_BYTES,
                    ))
            {
                return Ok(());
            }
            return Err(no(
                409,
                &format!(
                    "{name} needs a newer version of Kuvo to save larger skills. Try again after it updates."
                ),
            ));
        }
        if status != 200 {
            return Err((status, answer));
        }
        let have: HashSet<String> =
            serde_json::from_value(answer["have"].clone()).map_err(|_| invalid())?;
        blobs::store_files(&self.home, &mut files).map_err(|_| invalid())?;
        *value = json!(files);
        let missing: Files = value
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| {
                let hash = f["sha256"].as_str()?;
                (!have.contains(hash)).then_some((hash.to_owned(), blobs::size(f)?))
            })
            .collect();
        for group in pages(missing) {
            let bytes = collect(&self.home, &group)?;
            let mut offset = 0u64;
            loop {
                let (_, mut body) = peer_bytes(
                    "application/octet-stream",
                    bytes.clone(),
                    json!({"offset":offset}).as_object(),
                );
                body["files"] = json!(group);
                body["offset"] = json!(offset);
                let next = body["nextOffset"].as_u64();
                let (status, answer) = self
                    .peers
                    .forward(
                        key,
                        PeerAct {
                            method: "POST".into(),
                            item: "skill-files".into(),
                            body,
                        },
                    )
                    .await;
                if status != 200 {
                    return Err((status, answer));
                }
                let Some(n) = next else { break };
                offset = n;
            }
        }
        Ok(())
    }

    pub(super) fn expand_files(&self, value: &mut Value) -> Result<(), Reply> {
        if !value.is_array() || blobs::size(&value[0]).is_none() {
            return Ok(());
        }
        let mut files: Vec<SkillFile> =
            serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        let total = value
            .as_array()
            .unwrap()
            .iter()
            .try_fold(0usize, |n, f| n.checked_add(blobs::size(f)?));
        if files.len() > SKILL_FILES || total.is_none_or(|n| n > SKILL_BYTES) {
            return Err(invalid());
        }
        blobs::hydrate(&self.home, &mut files).map_err(|_| invalid())?;
        *value = json!(files);
        Ok(())
    }
}
