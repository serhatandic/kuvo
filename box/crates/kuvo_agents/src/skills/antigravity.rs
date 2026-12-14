//! Antigravity shares its skill folders with the user. A marker identifies a
//! delivery, but only unchanged files from that delivery can be taken back.
use super::*;
use kuvo_store::skills::{plain_store_root, real_file};
use std::path::Component;

// Keep the 64-byte stamp older versions read. The sidecar records only files
// successfully published here, never a listing of everything in the folder.
const MANIFEST: &str = ".kuvo-delivered-files.json";

#[cfg(test)]
thread_local! {
    pub(super) static AFTER_READ: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Manifest {
    version: u32,
    folder: String,
    stamp: String,
    files: BTreeMap<PathBuf, String>,
}

fn digest(path: &PathBuf, file: &SkillFile) -> String {
    fingerprint([(path, file)])
}

// A copied legacy folder can have the exact same contents and stamp. Accept
// only the declared name, its duplicate number and the native collision suffix.
fn legacy_name_matches(name: &str, readme: &SkillFile) -> bool {
    fn numbered(value: &str) -> bool {
        !value.starts_with('0') && value.parse::<usize>().is_ok_and(|n| n >= 2)
    }
    let Some(declared) = skill_about(&String::from_utf8_lossy(&readme.bytes))
        .name
        .filter(|n| safe_name(n))
    else {
        return false;
    };
    let base = kuvo_store::skills::delivery_names(std::iter::once(declared.as_str()));
    let Some(suffix) = name.strip_prefix(&base[0]) else {
        return false;
    };
    let duplicate = match suffix.rsplit_once("-kuvo-") {
        Some((prefix, n)) if numbered(n) => prefix,
        _ => suffix,
    };
    duplicate.is_empty() || duplicate.strip_prefix('-').is_some_and(numbered)
}

impl Manifest {
    pub(super) fn load(folder: &Path) -> Option<Self> {
        let stamp = generated_stamp(folder)?;
        let name = folder.file_name()?.to_str()?;
        let path = folder.join(MANIFEST);
        match path.symlink_metadata() {
            Ok(meta) if real_file(&meta) && meta.len() <= MAX_BYTES as u64 => {
                let manifest: Self = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
                (manifest.version == 1 && manifest.folder == name && manifest.stamp == stamp)
                    .then_some(manifest)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // Older deliveries stamped the complete set of non-hidden files.
                // If even one differs we cannot infer which ones were ours.
                let files = read_files(folder).ok()?;
                let readme = files.get(Path::new("SKILL.md"))?;
                if fingerprint(&files) != stamp || !legacy_name_matches(name, readme) {
                    return None;
                }
                let manifest = Self {
                    version: 1,
                    folder: name.to_owned(),
                    stamp,
                    files: files
                        .iter()
                        .map(|(p, f)| (p.clone(), digest(p, f)))
                        .collect(),
                };
                files::write_new(&path, &serde_json::to_vec(&manifest).ok()?).ok()?;
                Some(manifest)
            }
            _ => None,
        }
    }

    fn clear_files(&self, folder: &Path) -> io::Result<()> {
        for (relative, expected) in &self.files {
            // A profile can be edited or copied. Never follow a link or use
            // an absolute, parent or hidden path supplied by its manifest.
            if !relative.components().all(|c| {
                matches!(c, Component::Normal(name) if !name.to_string_lossy().starts_with('.'))
            }) {
                continue;
            }
            let path = folder.join(relative);
            let Some(parent) = path.parent() else {
                continue;
            };
            if !plain_store_root(folder, parent)
                || !path.symlink_metadata().is_ok_and(|meta| real_file(&meta))
            {
                continue;
            }
            let Ok(handle) = kuvo_os::files::open_payload(&path) else {
                continue;
            };
            let stamp = kuvo_os::files::opened_file_stamp(&handle)?;
            let Ok(file) = read_open_file(&handle, MAX_BYTES) else {
                continue;
            };
            drop(handle);
            #[cfg(test)]
            if let Some(after_read) = AFTER_READ.get() {
                after_read(&path);
            }
            if digest(relative, &file) != *expected {
                continue;
            }
            // The first read can race an editor or a moved directory. Only
            // unlink the same revision, verified again through the pinned parent.
            let removed =
                kuvo_os::files::remove_verified_file(folder, relative, &stamp, |current| {
                    Ok(digest(relative, &read_open_file(current, MAX_BYTES)?) == *expected)
                });
            if !matches!(removed, Ok(true)) {
                continue;
            }
            // Only empty directories can go. A sibling, even a hidden one,
            // keeps the directory and all its parents in place.
            for dir in parent.ancestors().take_while(|dir| *dir != folder) {
                if fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
        Ok(())
    }

    pub(super) fn remove(self, folder: &Path) -> io::Result<()> {
        self.clear_files(folder)?;
        fs::remove_file(folder.join(MANIFEST))?;
        fs::remove_file(folder.join(COPY_MARKER))?;
        match fs::remove_dir(folder) {
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
            result => result,
        }
    }
}

pub(super) fn deliver(
    folder: &Path,
    name: &str,
    skill: &Skill,
    previous: Option<Manifest>,
) -> io::Result<()> {
    if previous
        .as_ref()
        .is_some_and(|old| old.stamp == skill.stamp)
    {
        return Ok(());
    }
    let target = folder.join(name);
    let source = checked_files(skill)?;
    let mut manifest = Manifest {
        version: 1,
        folder: name.to_owned(),
        stamp: skill.stamp.clone(),
        files: BTreeMap::new(),
    };
    if let Some(old) = previous {
        old.clear_files(&target)?;
        for (relative, file) in &source {
            let path = target.join(relative);
            let parent = path.parent().expect("skill file has a parent");
            if !plain_store_root(&target, parent) || path.symlink_metadata().is_ok() {
                continue;
            }
            fs::create_dir_all(parent)?;
            files::write_new(&path, &file.bytes)?;
            fs::set_permissions(&path, file.permissions.clone())?;
            manifest
                .files
                .insert(relative.clone(), digest(relative, file));
        }
        files::write_atomic(&target.join(MANIFEST), &serde_json::to_vec(&manifest)?)?;
        files::write_atomic(&target.join(COPY_MARKER), skill.stamp.as_bytes())?;
    } else {
        let staging = tempfile::Builder::new()
            .prefix(".kuvo-skill-")
            .tempdir_in(folder)?;
        write_files(staging.path(), &source)?;
        manifest.files = source
            .iter()
            .map(|(p, f)| (p.clone(), digest(p, f)))
            .collect();
        files::write_new(
            &staging.path().join(MANIFEST),
            &serde_json::to_vec(&manifest)?,
        )?;
        files::write_new(&staging.path().join(COPY_MARKER), skill.stamp.as_bytes())?;
        fs::rename(staging.path(), target)?;
    }
    Ok(())
}
