//! A stored file has the same path and digest as an inline file. Its data is
//! "@<decoded length>" (outside the base64 alphabet). Only the stored-document
//! reader accepts references. Routes, revisions and installation still use bytes.
use super::*;
use kuvo_store::{
    files,
    skills::{SKILL_BYTES, SKILL_FILES},
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub fn directory(home: &Path) -> PathBuf {
    home.join("box/marketplace/skill-files-v1")
}

pub fn valid_digest(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn size(file: &Value) -> Option<usize> {
    file["data"].as_str()?.strip_prefix('@')?.parse().ok()
}

pub fn separate(doc: &Value) -> bool {
    doc["skillFiles"] == 1 || has_refs(doc)
}

pub fn has_refs(doc: &Value) -> bool {
    doc["skills"].as_array().into_iter().flatten().any(|s| {
        s["files"]
            .as_array()
            .and_then(|fs| fs.first())
            .and_then(size)
            .is_some()
    })
}

pub(super) fn valid_manifest(skill: &InstalledSkill) -> bool {
    let (count, limit) = match skill.origin.as_str() {
        "github" => (GITHUB_FILES, GITHUB_BYTES),
        "catalog" => (SKILL_MAX_FILES, SKILL_FILE_LIMIT),
        _ => (SKILL_FILES, SKILL_BYTES),
    };
    valid_metadata(skill)
        && check_files(&skill.files, count, limit, |f| {
            if !valid_digest(&f.sha256) {
                return None;
            }
            f.data.strip_prefix('@')?.parse().ok()
        })
}

pub fn read(home: &Path, hash: &str, size: usize) -> Option<Vec<u8>> {
    if !valid_digest(hash) || size > SKILL_BYTES {
        return None;
    }
    let path = directory(home).join(hash);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() != size as u64 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    (bytes.len() == size && sha256_hex(&bytes) == hash).then_some(bytes)
}

pub fn put(home: &Path, hash: &str, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > SKILL_BYTES || sha256_hex(bytes) != hash {
        return Err(CORRUPT.into());
    }
    if read(home, hash, bytes.len()).is_none() {
        files::write_atomic(&directory(home).join(hash), bytes).map_err(|_| {
            "Couldn’t save the skill files. Check free space and try again.".to_owned()
        })?;
    }
    Ok(())
}

pub fn store_files(home: &Path, list: &mut [SkillFile]) -> Result<(), String> {
    for file in list {
        let bytes = STANDARD
            .decode(&file.data)
            .map_err(|_| CORRUPT.to_owned())?;
        put(home, &file.sha256, &bytes)?;
        file.data = format!("@{}", bytes.len());
    }
    Ok(())
}

pub fn hydrate(home: &Path, list: &mut [SkillFile]) -> Result<(), String> {
    for file in list {
        if let Some(size) = file.data.strip_prefix('@') {
            let bytes = size
                .parse()
                .ok()
                .and_then(|n| read(home, &file.sha256, n))
                .ok_or_else(|| "Waiting for skill files from another computer.".to_owned())?;
            file.data = STANDARD.encode(bytes);
        }
    }
    Ok(())
}

pub fn load(home: &Path, doc: Option<&Value>) -> Result<Installations, String> {
    let mut state = parse_installations(doc)?;
    for skill in &mut state.skills {
        hydrate(home, &mut skill.files)?;
    }
    Ok(state)
}

/// Store and verify the files first. The caller commits the returned document
/// atomically and only then retires the previous revision's unreferenced files.
pub fn store(home: &Path, state: &Installations) -> Result<Value, String> {
    let mut manifest = state.clone();
    for skill in &mut manifest.skills {
        if !valid_installed_skill(skill) {
            return Err(CORRUPT.into());
        }
        store_files(home, &mut skill.files)?;
    }
    let mut value = json!(manifest);
    if !manifest.skills.is_empty() || manifest.removed_skills.is_some() {
        value["skillFiles"] = json!(1);
    }
    if serde_json::to_vec(&value).unwrap().len() > MAX_BYTES {
        return Err(FULL.into());
    }
    Ok(value)
}

pub fn references(doc: &Value) -> BTreeMap<String, usize> {
    doc["skills"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|s| s["files"].as_array().into_iter().flatten())
        .filter_map(|f| Some((f["sha256"].as_str()?.to_owned(), size(f)?)))
        .collect()
}

/// Run only at resident startup with both installation lists locked. Keep
/// inline digests too, so a version change can reuse their stored bytes.
pub(crate) fn reclaim_unused(home: &Path, shared: Option<&Value>, standalone: Option<&Value>) {
    use kuvo_os::files::{EntryKind, PinnedDirectory};

    let mut live = HashSet::new();
    for doc in [shared, standalone].into_iter().flatten() {
        if lacks_skills(doc) || doc.get("skillFiles").is_some_and(|v| v != 1) {
            return;
        }
        let Ok(list) = parse_installations(Some(doc)) else { return };
        for skill in list.skills {
            live.extend(skill.files.into_iter().map(|file| file.sha256));
        }
    }
    let Ok(root) = PinnedDirectory::open(home) else { return };
    let Ok(data) = root.open_dir("box") else { return };
    let Ok(marketplace) = data.open_dir("marketplace") else { return };
    let Ok(dir) = marketplace.open_dir("skill-files-v1") else { return };
    let Ok(entries) = dir.entries() else { return };
    for (name, kind) in entries {
        if kind == EntryKind::File
            && let Some(hash) = name.to_str()
            && valid_digest(hash)
            && !live.contains(hash)
        {
            let _ = dir.remove_file(hash);
        }
    }
}

/// Recreate a bounded inline copy only for a reader that needs it. If even
/// that copy would overflow, leave out whole packages, never partial files.
pub fn inline(home: &Path, doc: &Value, github: bool) -> Result<Value, String> {
    inline_copy(home, doc, InlineTarget::Reader { github })
}

/// A missing file must not prevent leadership of the other shared lists.
/// The checkpoint names omitted packages. The new main keeps its manifest
/// (including the hashes needed for repair) when it accepts its own tip.
pub(crate) fn checkpoint_copy(home: &Path, doc: &Value) -> Result<Value, String> {
    inline_copy(home, doc, InlineTarget::Checkpoint)
}

enum InlineTarget {
    Reader { github: bool },
    Checkpoint,
}

fn inline_copy(home: &Path, doc: &Value, target: InlineTarget) -> Result<Value, String> {
    let github = matches!(target, InlineTarget::Reader { github: true });
    if !separate(doc) {
        return Ok(doc.clone());
    }
    let mut state = parse_installations(Some(doc))?;
    let mut omitted = left_out(doc);
    let skills = std::mem::take(&mut state.skills);
    let mut value = json!(state);
    value[INLINE_COPY] = json!(true);
    let mut room = MAX_BYTES.saturating_sub(serde_json::to_vec(&value).unwrap().len());
    for mut skill in skills {
        let (count, limit) = inline_limits(github && skill.origin == "github");
        if skill.files.len() <= count
            && skill
                .files
                .iter()
                .map(|f| {
                    f.data
                        .strip_prefix('@')
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0usize)
                })
                .sum::<usize>()
                <= limit
        {
            if let Err(error) = hydrate(home, &mut skill.files) {
                if !matches!(target, InlineTarget::Checkpoint) {
                    return Err(error);
                }
                omitted.insert(skill.name);
                continue;
            }
            let len = serde_json::to_vec(&skill).unwrap().len() + 1;
            if len <= room && valid_files(&skill.files, count, limit) {
                room -= len;
                state.skills.push(skill);
                continue;
            }
        }
        omitted.insert(skill.name);
    }
    value["skills"] = json!(state.skills);
    if !omitted.is_empty() || lacks_skills(doc) {
        // A beta.67 reader reports a skillsLeftOut revision as behind indefinitely.
        value[if github {
            "fileSkillsLeftOut"
        } else {
            LEFT_OUT
        }] = json!(omitted);
    }
    if serde_json::to_vec(&value).unwrap().len() > MAX_BYTES {
        return Err(FULL.into());
    }
    Ok(value)
}

/// Snapshot requests identify the records already present. A signed response
/// can refer to those records by digest, even across restarts or missed saves.
/// Never expand a digest from an unverified or different local record.
fn apart(mut doc: Value) -> (Value, Vec<Value>) {
    let skills = doc
        .as_object_mut()
        .and_then(|m| m.remove("skills"))
        .and_then(|v| {
            if let Value::Array(rows) = v {
                Some(rows)
            } else {
                None
            }
        })
        .unwrap_or_default();
    (doc, skills)
}

// A change to one path in a large skill also reuses runs of unchanged
// references. This bounds both the request digest list and the edit reply.
const GROUP: usize = 16;

fn groups(skill: &Value) -> impl Iterator<Item = Value> + '_ {
    skill["files"]
        .as_array()
        .into_iter()
        .flat_map(|fs| fs.chunks(GROUP))
        .map(|chunk| json!(chunk))
}

pub fn known(doc: Option<&Value>) -> Value {
    let Some(doc) = doc else { return json!([]) };
    let (rest, skills) = apart(doc.clone());
    let mut hashes = vec![crate::model::fingerprint(&rest)];
    for skill in &skills {
        hashes.push(crate::model::fingerprint(skill));
        if skill["files"].as_array().is_some_and(|fs| fs.len() > GROUP) {
            hashes.extend(groups(skill).map(|group| crate::model::fingerprint(&group)));
        }
    }
    json!(hashes)
}

pub(crate) fn compact(doc: &Value, known: &Value) -> Value {
    let have: HashSet<_> = known
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if have.is_empty() {
        return doc.clone();
    }
    let (rest, skills) = apart(doc.clone());
    let shorten = |row: Value| {
        let digest = crate::model::fingerprint(&row);
        if have.contains(digest.as_str()) {
            Value::String(digest)
        } else {
            row
        }
    };
    let rows = skills
        .into_iter()
        .map(|skill| {
            let mut row = shorten(skill);
            if row["files"].as_array().is_some_and(|fs| fs.len() > GROUP) {
                let parts = groups(&row).map(shorten).collect();
                row.as_object_mut().unwrap().remove("files");
                row["groups"] = Value::Array(parts);
            }
            row
        })
        .collect::<Vec<_>>();
    let change = json!({"base":shorten(rest),"skills":rows});
    if serde_json::to_vec(&change).unwrap().len() <= MAX_BYTES {
        change
    } else {
        doc.clone()
    }
}

pub(crate) fn expand(doc: &Value, local: Option<&Value>) -> Result<Value, crate::Error> {
    if doc.get("base").is_none() {
        return Ok(doc.clone());
    }
    let (rest, skills) = apart(local.cloned().unwrap_or_default());
    let mut have = HashMap::new();
    for skill in &skills {
        for group in groups(skill) {
            have.insert(crate::model::fingerprint(&group), group);
        }
    }
    for row in std::iter::once(rest).chain(skills) {
        have.insert(crate::model::fingerprint(&row), row);
    }
    let expand = |row: &Value| match row.as_str() {
        Some(key) => have.get(key).cloned().ok_or(crate::Error::Conflict),
        None => Ok(row.clone()),
    };
    let mut result = expand(&doc["base"])?;
    if !result.is_object() {
        return Err(crate::Error::Conflict);
    }
    let mut rows = Vec::new();
    let mut room = MAX_BYTES;
    for item in doc["skills"].as_array().ok_or(crate::Error::Conflict)? {
        let mut row = expand(item)?;
        if let Some(parts) = row.as_object_mut().and_then(|m| m.remove("groups")) {
            let mut files = Vec::new();
            for group in parts.as_array().ok_or(crate::Error::Conflict)? {
                let Value::Array(chunk) = expand(group)? else {
                    return Err(crate::Error::Conflict);
                };
                if chunk.len() > GROUP || files.len() + chunk.len() > SKILL_FILES {
                    return Err(crate::Error::Conflict);
                }
                files.extend(chunk);
            }
            row["files"] = Value::Array(files);
        }
        room = room
            .checked_sub(serde_json::to_vec(&row).unwrap().len())
            .ok_or(crate::Error::Capacity)?;
        rows.push(row);
    }
    result["skills"] = Value::Array(rows);
    Ok(result)
}
