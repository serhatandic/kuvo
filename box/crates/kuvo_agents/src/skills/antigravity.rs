//! Antigravity shares its skill folders with the user. A marker identifies a
//! delivery, but only unchanged files from that delivery can be taken back.
use super::*;
use kuvo_os::files::PinnedDirectory;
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
struct Manifest {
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

fn valid_stamp(stamp: &str) -> bool {
    stamp.len() == 64 && stamp.bytes().all(|b| b.is_ascii_hexdigit())
}

fn safe_relative(relative: &Path) -> bool {
    !relative.as_os_str().is_empty()
        && relative.components().all(|c| {
            matches!(c, Component::Normal(name) if !name.to_string_lossy().starts_with('.'))
        })
}

fn manifest_on_disk(folder: &Path, manifest: &Manifest) -> bool {
    !manifest.files.is_empty()
        && manifest.files.iter().all(|(relative, expected)| {
            if !safe_relative(relative) {
                return false;
            }
            let path = folder.join(relative);
            let Some(parent) = path.parent() else { return false };
            if !plain_store_root(folder, parent) {
                return false;
            }
            let Ok(handle) = kuvo_os::files::open_payload(&path) else { return false };
            let Ok(file) = read_open_file(&handle, MAX_BYTES) else { return false };
            digest(relative, &file) == *expected
        })
}

impl Manifest {
    fn publish(&self, dir: &PinnedDirectory, replace: bool) -> io::Result<()> {
        kuvo_store::fence::check()?;
        dir.publish(MANIFEST, &serde_json::to_vec(self)?, replace)?;
        dir.publish(COPY_MARKER, self.stamp.as_bytes(), replace)
    }
}

pub(super) struct ManagedCopy {
    dir: PinnedDirectory,
    manifest: Manifest,
}

impl ManagedCopy {
    pub(super) fn load(folder: &Path) -> Option<Self> {
        let dir = PinnedDirectory::open(folder).ok()?;
        let marker = dir.open_file(COPY_MARKER).ok()?;
        let stamp = String::from_utf8(read_open_file(&marker, 64).ok()?.bytes).ok()?;
        let name = folder.file_name()?.to_str()?;
        let manifest = match dir.open_file(MANIFEST) {
            Ok(file) => {
                let bytes = read_open_file(&file, MAX_BYTES).ok()?.bytes;
                let manifest: Manifest = serde_json::from_slice(&bytes).ok()?;
                if manifest.version != 1 || manifest.folder != name || !valid_stamp(&manifest.stamp) {
                    return None;
                }
                if manifest.stamp == stamp {
                    manifest
                } else {
                    // A stop between publishing the manifest and its marker leaves the new
                    // manifest over the old marker. Accept it only when every file it lists
                    // is still exactly what it records, then repair the marker.
                    if !manifest_on_disk(folder, &manifest) {
                        return None;
                    }
                    kuvo_store::fence::check().ok()?;
                    dir.publish(COPY_MARKER, manifest.stamp.as_bytes(), true).ok()?;
                    manifest
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !valid_stamp(&stamp) {
                    return None;
                }
                // Older deliveries stamped the complete set of non-hidden files.
                // If even one differs we cannot infer which ones were ours.
                let files = read_files(folder).ok()?;
                let readme = files.get(Path::new("SKILL.md"))?;
                if fingerprint(&files) != stamp || !legacy_name_matches(name, readme) {
                    return None;
                }
                let manifest = Manifest {
                    version: 1,
                    folder: name.to_owned(),
                    stamp,
                    files: files
                        .iter()
                        .map(|(p, f)| (p.clone(), digest(p, f)))
                        .collect(),
                };
                kuvo_store::fence::check().ok()?;
                dir.publish(MANIFEST, &serde_json::to_vec(&manifest).ok()?, false)
                    .ok()?;
                manifest
            }
            _ => return None,
        };
        dir.check().ok()?;
        Some(Self { dir, manifest })
    }

    fn clear_files(&self, folder: &Path) -> io::Result<()> {
        for (relative, expected) in &self.manifest.files {
            // A profile can be edited or copied. Never follow a link or use
            // an absolute, parent or hidden path supplied by its manifest.
            if !safe_relative(relative) {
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
            self.dir.check()?;
            if digest(relative, &file) != *expected {
                continue;
            }
            // The first read can race an editor or a moved directory. Only
            // unlink the same revision, verified again through the pinned parent.
            let removed =
                kuvo_os::files::remove_verified_file(folder, relative, &stamp, |current| {
                    Ok(digest(relative, &read_open_file(current, MAX_BYTES)?) == *expected)
                });
            match removed {
                Ok(true) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Err(error),
                _ => continue,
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
        self.dir.remove_file(COPY_MARKER)?;
        self.dir.remove_file(MANIFEST)?;
        drop(self.dir);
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
    previous: Option<ManagedCopy>,
) -> io::Result<()> {
    if previous
        .as_ref()
        .is_some_and(|old| old.manifest.stamp == skill.stamp)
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
        old.dir.check()?;
        for (relative, file) in &source {
            let path = target.join(relative);
            let parent = path.parent().expect("skill file has a parent");
            if !plain_store_root(&target, parent) {
                continue;
            }
            match path.symlink_metadata() {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir_all(parent)?;
                    files::write_new(&path, &file.bytes)?;
                    fs::set_permissions(&path, file.permissions.clone())?;
                }
                Ok(meta) if real_file(&meta) => {
                    // A file left by an interrupted update matches what this version writes:
                    // take it back into the manifest. Anything else is the user's and stays.
                    let Ok(handle) = kuvo_os::files::open_payload(&path) else { continue };
                    let Ok(current) = read_open_file(&handle, MAX_BYTES) else { continue };
                    if digest(relative, &current) != digest(relative, file) {
                        continue;
                    }
                    fs::set_permissions(&path, file.permissions.clone())?;
                }
                _ => continue,
            }
            manifest
                .files
                .insert(relative.clone(), digest(relative, file));
        }
        manifest.publish(&old.dir, true)?;
    } else {
        let staging = tempfile::Builder::new()
            .prefix(".kuvo-skill-")
            .tempdir_in(folder)?;
        write_files(staging.path(), &source)?;
        manifest.files = source
            .iter()
            .map(|(p, f)| (p.clone(), digest(p, f)))
            .collect();
        manifest.publish(&PinnedDirectory::open(staging.path())?, false)?;
        fs::rename(staging.path(), target)?;
    }
    Ok(())
}
