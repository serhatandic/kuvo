//! Chrome writes under a GUID. Only its completion event followed by a successful
//! rename earns a receipt. A receipt can verify a directory entry, never supply a path.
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

fn receipt(name: &str, stamp: &FileStamp) -> String {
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

fn receipts(browser: &Path) -> io::Result<BTreeSet<String>> {
    match open_payload_in(browser, RECEIPTS) {
        Ok(file) => Ok(serde_json::from_reader(file)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(e),
    }
}

pub fn record(home: &Path, target: &Path, source: &fs::File) -> io::Result<()> {
    let folder = folder(home)?;
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let stamp = opened_file_stamp(source)?;
    if opened_file_stamp(&open_payload_in(&folder, name)?)? != stamp {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let browser = home.join("browser");
    let mut kept = receipts(&browser)?;
    kept.insert(receipt(name, &stamp));
    kuvo_store::files::write_secret(&browser.join(RECEIPTS), &serde_json::to_vec(&kept)?)
}

#[derive(Default)]
pub struct Inventory {
    verified: Vec<(String, FileStamp)>,
    other: Option<u64>,
}

impl Inventory {
    pub fn read(home: &Path) -> io::Result<Self> {
        let folder = folder(home)?;
        let mut result = Self::default();
        let entries = match fs::read_dir(&folder) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(result),
            entries => entries?,
        };
        let kept = receipts(&home.join("browser"))?;
        for entry in entries {
            let entry = entry?;
            let meta = entry.metadata()?;
            if !meta.is_file() {
                continue;
            }
            if let Some(name) = entry.file_name().to_str()
                && let Ok(file) = open_payload_in(&folder, name)
            {
                let stamp = opened_file_stamp(&file)?;
                if kept.contains(&receipt(name, &stamp)) {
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
            digest.update(receipt(name, stamp));
        }
        Downloads {
            revision: hex::encode(digest.finalize()),
            count: self.verified.len(),
            bytes: self.verified.iter().map(|(_, s)| s.size).sum(),
            other: self.other,
        }
    }

    pub fn delete(self, home: &Path) -> io::Result<()> {
        for (name, stamp) in self.verified {
            remove(home, &name, &stamp)?;
        }
        Ok(())
    }
}

fn remove(home: &Path, name: &str, stamp: &FileStamp) -> io::Result<bool> {
    kuvo_store::fence::check()?;
    remove_idle_file(home, &Path::new("browser/downloads").join(name), stamp)
}

/// Only a GUID temporary file seen during this transfer can be discarded on cancellation.
/// The suffix alone cannot distinguish a partial file from a completed download.
pub struct Partial {
    name: String,
    stamp: FileStamp,
}

impl Partial {
    pub fn observe(home: &Path, guid: &str, started: std::time::SystemTime) -> Option<Self> {
        if guid.len() != 36
            || !guid.bytes().enumerate().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                }
            })
        {
            return None;
        }
        let name = format!("{guid}.crdownload");
        let file = open_payload_in(&folder(home).ok()?, &name).ok()?;
        if file.metadata().ok()?.created().ok()? < started {
            return None;
        }
        Some(Self {
            name,
            stamp: opened_file_stamp(&file).ok()?,
        })
    }

    pub fn canceled(self, home: &Path, received: Option<u64>) {
        if received == Some(self.stamp.size) {
            let _ = remove(home, &self.name, &self.stamp);
        }
    }
}
