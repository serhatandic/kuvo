//! Chrome writes under a GUID. Only its completion event followed by a successful
//! rename earns a receipt. A receipt can verify a directory entry, never supply a path.
pub(crate) mod recovery;
use hmac::{Hmac, Mac};
use kuvo_os::files::{FileStamp, open_payload_in, opened_file_stamp, remove_idle_file};
use kuvo_protocol::settings_pages::storage::Downloads;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

const RECEIPTS: &str = "completed-downloads-v1.json";

fn check_folder(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(io::ErrorKind::NotADirectory.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn folder(home: &Path) -> io::Result<PathBuf> {
    let browser = home.join("browser");
    check_folder(&browser)?;
    let folder = browser.join("downloads");
    check_folder(&folder)?;
    Ok(folder)
}

/// Chrome downloads into a staging folder only Kuvo and Chrome write in. Only a
/// completed download is moved into `downloads`, so a file the person keeps
/// there can never be taken for a download.
pub fn staging(home: &Path) -> io::Result<PathBuf> {
    let browser = home.join("browser");
    check_folder(&browser)?;
    let staging = browser.join("in-progress");
    check_folder(&staging)?;
    Ok(staging)
}

/// Prepare both folders before Chrome starts and return the staging folder it
/// downloads into. A finished download is never removed here: one Chrome
/// completed while the last run was ending is moved into `downloads`, and one
/// that can't be moved stays where it is. Even after cancellation, Chrome can
/// resume a partial. Leave those files to Chrome across restarts too.
pub fn prepare(home: &Path) -> io::Result<PathBuf> {
    let downloads = folder(home)?;
    let staging = staging(home)?;
    kuvo_store::files::create_private_dirs(&downloads)?;
    kuvo_store::files::create_private_dirs(&staging)?;
    for entry in fs::read_dir(&staging)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                eprintln!("Couldn't read the browser's download folder: {error}");
                break;
            }
        };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        // A tool download must go through finish_download again, with
        // its original name and today's rules, even after an interruption.
        if valid_guid(&name) && !owner_file(&staging, &name)?.try_exists()?
            && let Err(error) = rescue(home, &staging, &downloads, &name)
        {
            eprintln!("Couldn't keep a completed browser download from the last run: {error}");
        }
    }
    Ok(staging)
}

const OWNER: &str = ".agent-v1.json";

fn owner_file(staging: &Path, guid: &str) -> io::Result<PathBuf> {
    if !valid_guid(guid) { return Err(io::ErrorKind::InvalidInput.into()); }
    Ok(staging.join(format!("{guid}{OWNER}")))
}

pub(super) fn remember(staging: &Path, guid: &str, session: &str, name: &str) -> io::Result<()> {
    let path = owner_file(staging, guid)?;
    kuvo_store::files::write_secret(&path, &serde_json::to_vec(&(session, name))?)
}

pub(super) fn owner(staging: &Path, guid: &str) -> io::Result<Option<(String, String)>> {
    let path = owner_file(staging, guid)?;
    kuvo_store::files::read_record(&path, |bytes| serde_json::from_slice(bytes).map_err(Into::into))
}

pub(super) fn forget(staging: &Path, guid: &str) -> io::Result<()> {
    kuvo_store::files::remove_file_synced(&owner_file(staging, guid)?)
}

/// Called before Chrome can start another download. Keep attribution for
/// partials as long as Chrome keeps the file, even after a cancellation.
pub(super) fn pending(staging: &Path) -> io::Result<Vec<String>> {
    let mut ready = Vec::new();
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(guid) = name.to_str().and_then(|name| name.strip_suffix(OWNER)).filter(|id| valid_guid(id)) else { continue };
        if staging.join(guid).try_exists()? {
            ready.push(guid.to_owned());
        } else if !staging.join(format!("{guid}.crdownload")).try_exists()? {
            forget(staging, guid)?;
        }
    }
    Ok(ready)
}

/// Chrome names a download by its GUID only once it's complete. Its original
/// name was in the run that ended, so it keeps the GUID.
fn rescue(home: &Path, staging: &Path, downloads: &Path, name: &str) -> io::Result<()> {
    let file = open_payload_in(staging, name)?;
    let source = staging.join(name);
    kuvo_store::files::seal_file(&source)?;
    let target = place_named(&source, downloads, name)?.ok_or(io::ErrorKind::AlreadyExists)?;
    kuvo_store::files::sync_parent(&target)?;
    let stamp = opened_file_stamp(&file)?;
    if stamp.created_ns.is_some() {
        record(home, &target, &stamp)?;
    }
    Ok(())
}

/// Move `source` into `folder` under `name`, adding ` 2`, ` 3`… beside existing files.
pub(crate) fn place_named(source: &Path, folder: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    for target in candidates(folder, name)? {
        if place(source, &target)? { return Ok(Some(target)); }
    }
    Ok(None)
}

/// A collision can change the file a rule names. Weigh the actual name
/// before each exclusive placement, including a second or subsequent copy.
pub(super) fn candidates<'a>(folder: &'a Path, name: &str) -> io::Result<impl Iterator<Item=PathBuf> + use<'a>> {
    let path = Path::new(name);
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let (stem, extension) = if extension.len() > 20 {
        (name, String::new())
    } else {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        (stem, extension)
    };
    let mut stem = stem.chars().take(200).collect::<String>();
    while stem.len() + extension.len() > 200 {
        stem.pop();
    }
    let safe = format!("{stem}{extension}");
    Ok((1..10000).map(move |n| folder.join(if n == 1 {
        safe.clone()
    } else {
        format!("{stem} {n}{extension}")
    })))
}

pub(super) fn place(source: &Path, target: &Path) -> io::Result<bool> {
    kuvo_store::fence::check()?;
    match kuvo_os::files::place_exclusive(source, target) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
        Ok(()) => Ok(true),
    }
}

fn fingerprint(name: &str, stamp: &FileStamp) -> String {
    let FileStamp {
        device,
        file,
        created_ns,
        modified_ns,
        changed_ns,
        size,
    } = stamp;
    hex::encode(Sha256::digest(format!(
        "{device}:{file}:{created_ns:?}:{modified_ns}:{changed_ns}:{size}:{name}"
    )))
}

// The public metadata digest alone is reproducible by anyone who can edit the
// receipt list. Keep the signing key outside the browser tree, local to this computer.
const KEY: &str = "browser-downloads-v1.key";

fn key(home: &Path) -> io::Result<[u8; 32]> {
    use std::io::Read;
    let file = open_payload_in(&home.join("run"), KEY)?;
    let mut key = [0; 32];
    if file.metadata()?.len() != 32 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    (&file).read_exact(&mut key)?;
    Ok(key)
}

fn receipt(key: &[u8; 32], name: &str, stamp: &FileStamp) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("32-byte key");
    mac.update(fingerprint(name, stamp).as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn receipts(browser: &Path) -> io::Result<BTreeSet<String>> {
    match open_payload_in(browser, RECEIPTS) {
        Ok(file) => Ok(serde_json::from_reader(file)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(e),
    }
}

fn record(home: &Path, target: &Path, stamp: &FileStamp) -> io::Result<()> {
    static RECORD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = RECORD.lock().unwrap_or_else(|e| e.into_inner());
    let folder = folder(home)?;
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    if &opened_file_stamp(&open_payload_in(&folder, name)?)? != stamp {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let browser = home.join("browser");
    let mut kept = receipts(&browser)?;
    let key = match key(home) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut key = [0; 32];
            getrandom::fill(&mut key).map_err(io::Error::other)?;
            kuvo_store::files::write_new_alone(&home.join("run").join(KEY), &key)?;
            key
        }
        existing => existing?,
    };
    kept.insert(receipt(&key, name, stamp));
    kuvo_store::files::write_secret(&browser.join(RECEIPTS), &serde_json::to_vec(&kept)?)
}

#[derive(Default)]
pub struct Inventory {
    verified: Vec<(String, FileStamp)>,
    other: Option<u64>,
    deleted: Option<(u64, String)>,
}

impl Inventory {
    pub fn read(home: &Path) -> io::Result<Self> {
        let folder = folder(home)?;
        let mut result = Self {
            deleted: recovery::summary(home, kuvo_store::now_ms())?,
            ..Self::default()
        };
        let entries = match fs::read_dir(&folder) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(result),
            entries => entries?,
        };
        let kept = receipts(&home.join("browser"))?;
        let key = if kept.is_empty() {
            None
        } else {
            match key(home) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                result => Some(result?),
            }
        };
        for entry in entries {
            let entry = entry?;
            let meta = entry.metadata()?;
            if !meta.is_file() {
                continue;
            }
            if let Some(key) = &key
                && let Some(name) = entry.file_name().to_str()
                && let Ok(file) = open_payload_in(&folder, name)
            {
                let stamp = opened_file_stamp(&file)?;
                if kept.contains(&receipt(key, name, &stamp)) {
                    result.verified.push((name.to_owned(), stamp));
                    continue;
                }
            }
            *result.other.get_or_insert(0) += meta.len();
        }
        result.verified.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(result)
    }

    pub fn summary(&self) -> Downloads {
        let mut digest = Sha256::new();
        for (name, stamp) in &self.verified {
            digest.update(fingerprint(name, stamp));
        }
        Downloads {
            revision: hex::encode(digest.finalize()),
            count: self.verified.len(),
            bytes: self.verified.iter().map(|(_, s)| s.size).sum(),
            other: self.other,
            deleted: self.deleted.clone(),
        }
    }

    pub fn delete(self, home: &Path) -> io::Result<()> {
        recovery::delete(home, self.verified)
    }
}

fn remove(home: &Path, name: &str, stamp: &FileStamp) -> io::Result<bool> {
    kuvo_store::fence::check()?;
    remove_idle_file(home, &Path::new("browser/downloads").join(name), stamp)
}

fn valid_guid(guid: &str) -> bool {
    guid.len() == 36
        && guid.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// Chrome's completed download, still in the staging folder under its GUID.
pub struct Completion {
    file: fs::File,
    verified: Option<FileStamp>,
}

impl Completion {
    /// Never let startup recovery publish a refused download. Only discard
    /// Chrome's own staging entry, still the same file we opened by GUID.
    pub(super) fn refused(self, staging: &Path, guid: &str) -> io::Result<()> {
        kuvo_store::fence::check()?;
        let stamp = opened_file_stamp(&self.file)?;
        drop(self.file);
        kuvo_os::files::remove_verified_file(staging, Path::new(guid), &stamp, |_| Ok(true)).map(drop)
    }

    pub fn record(self, home: &Path, target: &Path) -> io::Result<()> {
        let Some(mut expected) = self.verified else {
            return Ok(());
        };
        let stamp = opened_file_stamp(&self.file)?;
        expected.changed_ns = stamp.changed_ns; // rename changes ctime
        if stamp != expected {
            return Err(io::ErrorKind::InvalidData.into());
        }
        record(home, target, &stamp)
    }
}

/// The staging folder holds only Chrome's downloads, so the file under the
/// GUID at its completion is that download, however Chrome wrote it there.
pub fn completed(staging: &Path, guid: &str, received: Option<f64>) -> Option<Completion> {
    if !valid_guid(guid) {
        return None;
    }
    let file = open_payload_in(staging, guid).ok()?;
    let stamp = opened_file_stamp(&file).ok()?;
    // Missing birth time or byte count leaves a usable download with no
    // authority for Storage to remove it.
    let verified = stamp.created_ns.is_some() && received == Some(stamp.size as f64);
    Some(Completion {
        file,
        verified: verified.then_some(stamp),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID: &str = "12345678-1234-4123-8123-12345678900a";

    fn home() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let staging = home.path().join("browser/in-progress");
        let downloads = home.path().join("browser/downloads");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(home.path().join("run")).unwrap();
        (home, staging, downloads)
    }

    #[test]
    fn a_completed_download_is_verified_by_its_byte_count_alone() {
        let (_home, staging, _) = home();
        fs::write(staging.join(GUID), b"data").unwrap();
        let completion = completed(&staging, GUID, Some(4.0)).unwrap();
        assert_eq!(completion.verified.is_some(), completion.file.metadata().unwrap().created().is_ok());
        // A byte count that doesn't match keeps the file but gives Storage no
        // authority to remove it.
        assert!(completed(&staging, GUID, Some(3.0)).unwrap().verified.is_none());
        assert!(completed(&staging, GUID, None).unwrap().verified.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_under_the_guid_is_never_taken_for_a_download() {
        let (home, staging, _) = home();
        let outside = home.path().join("outside");
        fs::write(&outside, b"mine").unwrap();
        std::os::unix::fs::symlink(&outside, staging.join(GUID)).unwrap();
        assert!(completed(&staging, GUID, Some(4.0)).is_none());
    }

    #[test]
    fn prepare_moves_finished_downloads_and_leaves_chromes_partials() {
        let (home, staging, downloads) = home();
        fs::write(staging.join(GUID), "finished").unwrap();
        fs::write(staging.join(format!("{GUID}.crdownload")), "partial").unwrap();
        fs::write(staging.join("Unconfirmed 1.crdownload"), "partial").unwrap();
        fs::write(staging.join("unknown"), "kept").unwrap();
        prepare(home.path()).unwrap();
        assert_eq!(fs::read_to_string(downloads.join(GUID)).unwrap(), "finished");
        assert!(!staging.join(GUID).exists());
        assert_eq!(fs::read(staging.join(format!("{GUID}.crdownload"))).unwrap(), b"partial");
        assert_eq!(fs::read(staging.join("Unconfirmed 1.crdownload")).unwrap(), b"partial");
        assert_eq!(fs::read_to_string(staging.join("unknown")).unwrap(), "kept");
        // A second completed file under the same GUID gets a distinct name,
        // and the first is untouched.
        fs::write(staging.join(GUID), "second").unwrap();
        prepare(home.path()).unwrap();
        assert_eq!(fs::read_to_string(downloads.join(GUID)).unwrap(), "finished");
        assert_eq!(fs::read_to_string(downloads.join(format!("{GUID} 2"))).unwrap(), "second");
        // Both rescued downloads can be cleaned up from Storage when the
        // platform records birth times.
        let inventory = Inventory::read(home.path()).unwrap();
        if fs::metadata(downloads.join(GUID)).unwrap().created().is_ok() {
            assert_eq!(inventory.summary().count, 2);
            assert_eq!(inventory.summary().other, None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn prepare_leaves_a_finished_download_it_cannot_move() {
        let (home, staging, _) = home();
        let outside = home.path().join("outside");
        fs::write(&outside, b"mine").unwrap();
        std::os::unix::fs::symlink(&outside, staging.join(GUID)).unwrap();
        prepare(home.path()).unwrap();
        assert!(fs::symlink_metadata(staging.join(GUID)).unwrap().is_symlink());
        assert_eq!(fs::read(&outside).unwrap(), b"mine");
    }
}
