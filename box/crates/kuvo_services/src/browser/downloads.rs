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

/// Chrome downloads into a staging folder Kuvo owns and empties at each launch.
/// Only a completed download is moved into `downloads`, so a file already there
/// can never be taken for a download.
pub fn staging(home: &Path) -> io::Result<PathBuf> {
    let browser = home.join("browser");
    check_folder(&browser)?;
    let staging = browser.join("in-progress");
    check_folder(&staging)?;
    Ok(staging)
}

/// Prepare the completed-downloads folder and return the emptied staging folder
/// Chrome is told to download into.
pub fn prepare(home: &Path) -> io::Result<PathBuf> {
    let downloads = folder(home)?;
    let staging = staging(home)?;
    kuvo_store::files::create_private_dirs(&downloads)?;
    kuvo_store::files::create_private_dirs(&staging)?;
    // Chrome renames a completed download to its GUID before the box moves it
    // into `downloads`. Rescue those before clearing partials and leftovers.
    let mut kept = BTreeSet::new();
    for entry in fs::read_dir(&staging)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !valid_guid(&name) || open_payload_in(&staging, &name).is_err() {
            continue;
        }
        let source = staging.join(&name);
        if let Err(error) = kuvo_store::files::seal_file(&source) {
            eprintln!("Couldn't seal a completed browser download from the last run: {error}");
            kept.insert(name);
            continue;
        }
        match place_named(&source, &downloads, &name) {
            Ok(Some(target)) => {
                if let Err(error) = kuvo_store::files::sync_parent(&target) {
                    eprintln!("Couldn't verify a recovered browser download: {error}");
                }
            }
            Ok(None) => {
                kept.insert(name);
            }
            Err(error) => {
                eprintln!("Couldn't keep a completed browser download from the last run: {error}");
                kept.insert(name);
            }
        }
    }
    for entry in fs::read_dir(&staging)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(|name| kept.contains(name)) {
            continue;
        }
        kuvo_os::files::remove_tree(&entry.path())?;
    }
    Ok(staging)
}

/// Move `source` into `folder` under `name`, adding ` 2`, ` 3`… beside existing files.
pub(crate) fn place_named(source: &Path, folder: &Path, name: &str) -> io::Result<Option<PathBuf>> {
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
            return Ok(None);
        };
        (stem, extension)
    };
    let mut stem = stem.chars().take(200).collect::<String>();
    while stem.len() + extension.len() > 200 {
        stem.pop();
    }
    let safe = format!("{stem}{extension}");
    for n in 1..10000 {
        let target = folder.join(if n == 1 {
            safe.clone()
        } else {
            format!("{stem} {n}{extension}")
        });
        kuvo_store::fence::check()?;
        match kuvo_os::files::place_exclusive(source, &target) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
            Ok(()) => return Ok(Some(target)),
        }
    }
    Ok(None)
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

/// Pin the first payload seen during progress. Chrome can briefly reserve
/// GUID.crdownload with an empty file before moving its payload over it.
pub struct Partial {
    stamp: FileStamp,
    reservation: Option<fs::File>,
    /// A progress event claimed bytes while the empty reservation was still empty.
    claimed_empty: bool,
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

pub struct Completion {
    file: fs::File,
    verified: Option<FileStamp>,
}

impl Completion {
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

impl Partial {
    fn matches(&self, stamp: &FileStamp) -> bool {
        self.stamp.device == stamp.device
            && self.stamp.file == stamp.file
            && self.stamp.created_ns == stamp.created_ns
    }

    /// Chrome can replace its empty reservation with the payload in the instant
    /// before the completion event, with no later progress event to observe it.
    fn handed_off(&self, stamp: &FileStamp, received: Option<f64>) -> Option<bool> {
        let reservation = self.reservation.as_ref()?;
        Some(
            !self.claimed_empty
                && stamp.size > 0
                && received == Some(stamp.size as f64)
                && reservation.metadata().ok()?.len() == 0,
        )
    }

    pub fn observe(
        home: &Path,
        guid: &str,
        previous: Option<&mut Self>,
        received: Option<f64>,
    ) -> Option<Self> {
        if previous.as_ref().is_some_and(|first| first.reservation.is_none()) || !valid_guid(guid) {
            return None;
        }
        let folder = staging(home).ok()?;
        let (file, temporary) = match open_payload_in(&folder, &format!("{guid}.crdownload")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                (open_payload_in(&folder, guid).ok()?, false)
            }
            Err(_) => return None,
            result => (result.ok()?, true),
        };
        let stamp = opened_file_stamp(&file).ok()?;
        if let Some(first) = previous {
            if first.matches(&stamp) {
                if stamp.size == 0 {
                    if received.is_some_and(|bytes| bytes > 0.) {
                        first.claimed_empty = true;
                    }
                    return None;
                }
            } else {
                // Consume the one possible handoff even on rejection. An
                // empty replacement cannot earn a receipt by growing later.
                let empty = first.reservation.take()?;
                // Chrome replaces its empty reservation with the payload.
                // The staging folder belongs to Kuvo, so its creation order
                // says nothing; the payload must have all the bytes reported.
                if first.claimed_empty
                    || stamp.size == 0
                    || received != Some(stamp.size as f64)
                    || empty.metadata().ok()?.len() != 0
                {
                    return None;
                }
            }
            return Some(Self { stamp, reservation: None, claimed_empty: false });
        }
        // If the final name already exists beside the empty partial, it
        // cannot be the result of Chrome moving this download into place.
        let reservation = (temporary
            && stamp.size == 0
            && fs::symlink_metadata(folder.join(guid))
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound))
        .then_some(file);
        Some(Self { stamp, reservation, claimed_empty: false })
    }

    pub fn completed(
        folder: &Path,
        guid: &str,
        partial: Option<Self>,
        received: Option<f64>,
    ) -> Option<Completion> {
        if !valid_guid(guid) {
            return None;
        }
        let file = open_payload_in(folder, guid).ok()?;
        let stamp = opened_file_stamp(&file).ok()?;
        let created = file.metadata().ok()?.created().ok();
        let observed = match &partial {
            Some(first) if first.matches(&stamp) => true,
            Some(first) => first.handed_off(&stamp, received)?,
            // A completed event can arrive with no inProgress before it: Chrome
            // wrote in the staging folder, which holds only its downloads.
            None => true,
        };
        if !observed {
            return None;
        }
        // Missing birth time or byte count leaves a usable download with no
        // authority for Storage to remove it.
        let verified = observed && created.is_some() && received == Some(stamp.size as f64);
        Some(Completion {
            file,
            verified: verified.then_some(stamp),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID: &str = "12345678-1234-4123-8123-12345678900a";

    fn scratch() -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("browser/in-progress");
        fs::create_dir_all(&folder).unwrap();
        (home, folder)
    }

    fn payload(folder: &Path) -> FileStamp {
        let path = folder.join(format!("{GUID}.crdownload"));
        fs::write(&path, b"data").unwrap();
        let file = open_payload_in(folder, &format!("{GUID}.crdownload")).unwrap();
        opened_file_stamp(&file).unwrap()
    }

    fn reservation(folder: &Path, name: &str) -> fs::File {
        let path = folder.join(name);
        fs::write(&path, []).unwrap();
        open_payload_in(folder, name).unwrap()
    }

    fn partial(folder: &Path, stamp: &FileStamp, reservation_name: &str, created_ns: Option<i128>) -> Partial {
        Partial {
            stamp: FileStamp {
                device: stamp.device,
                file: stamp.file.wrapping_add(1),
                created_ns,
                modified_ns: stamp.modified_ns,
                changed_ns: stamp.changed_ns,
                size: 0,
            },
            reservation: Some(reservation(folder, reservation_name)),
            claimed_empty: false,
        }
    }

    #[test]
    fn a_handoff_accepts_equal_creation_times() {
        let (home, folder) = scratch();
        let stamp = payload(&folder);
        let first = partial(&folder, &stamp, "reservation-a", stamp.created_ns);
        assert_eq!(first.handed_off(&stamp, Some(4.0)), Some(true));
        let mut observed = partial(&folder, &stamp, "reservation-b", stamp.created_ns);
        let next = Partial::observe(home.path(), GUID, Some(&mut observed), Some(4.0))
            .expect("an equal creation time is accepted");
        assert!(next.matches(&stamp));
    }

    #[test]
    fn a_handoff_accepts_missing_birth_time() {
        let (home, folder) = scratch();
        let stamp = payload(&folder);
        let first = partial(&folder, &stamp, "reservation-a", None);
        assert_eq!(first.handed_off(&stamp, Some(4.0)), Some(true));
        let mut observed = partial(&folder, &stamp, "reservation-b", None);
        let next = Partial::observe(home.path(), GUID, Some(&mut observed), Some(4.0))
            .expect("a missing birth time is accepted");
        assert!(next.matches(&stamp));
    }

    #[test]
    fn prepare_rescues_completed_downloads_and_clears_leftovers() {
        let home = tempfile::tempdir().unwrap();
        let browser = home.path().join("browser");
        let staging = browser.join("in-progress");
        let downloads = browser.join("downloads");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join(GUID), "finished").unwrap();
        fs::write(staging.join(format!("{GUID}.crdownload")), "partial").unwrap();
        fs::write(staging.join("leftover"), "temp").unwrap();
        prepare(home.path()).unwrap();
        assert_eq!(fs::read_to_string(downloads.join(GUID)).unwrap(), "finished");
        assert!(!staging.join(GUID).exists());
        assert!(!staging.join(format!("{GUID}.crdownload")).exists());
        assert!(!staging.join("leftover").exists());
        // A second completed file under the same GUID gets a distinct name.
        fs::write(staging.join(GUID), "second").unwrap();
        prepare(home.path()).unwrap();
        assert_eq!(fs::read_to_string(downloads.join(GUID)).unwrap(), "finished");
        assert_eq!(fs::read_to_string(downloads.join(format!("{GUID} 2"))).unwrap(), "second");
    }
}
