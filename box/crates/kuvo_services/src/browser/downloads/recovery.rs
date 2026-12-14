//! Keep a durable private copy before asking the platform to remove the
//! exact completed file. A changed or unrelated file is never swept.
use super::*;
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

const INDEX: &str = "deleted-downloads-v1.json";
const FOLDER: &str = "run/deleted-downloads";
const WEEK: i64 = 7 * 24 * 60 * 60 * 1000;
static CHANGES: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize)]
pub(super) struct Deleted {
    id: String,
    original: String,
    until: i64,
    signature: String,
    #[serde(skip)]
    stamp: Option<FileStamp>,
}

impl Deleted {
    fn signed_name(&self) -> String {
        format!("deleted-v1/{}/{}/{}", self.id, self.until, self.original)
    }
    fn valid(&self, key: &[u8; 32], stamp: &FileStamp) -> bool {
        self.signature == receipt(key, &self.signed_name(), stamp)
    }
    fn remove(&self, home: &Path) -> io::Result<bool> {
        kuvo_store::fence::check()?;
        remove_idle_file(
            home,
            &Path::new(FOLDER).join(&self.id),
            self.stamp.as_ref().ok_or(io::ErrorKind::InvalidData)?,
        )
    }
    fn restore(&self, home: &Path) -> io::Result<()> {
        let folder = folder(home)?;
        let name = Path::new(&self.original);
        let stem = name
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let ext = &self.original[stem.len()..];
        let mut file = open_payload_in(&home.join(FOLDER), &self.id)?;
        let expected = self.stamp.as_ref().ok_or(io::ErrorKind::InvalidData)?;
        for n in 0..10000 {
            let new = if n == 0 {
                self.original.clone()
            } else {
                format!("{stem} ({n}){ext}")
            };
            let target = folder.join(&new);
            if target.try_exists()? {
                continue;
            }
            kuvo_store::fence::check()?;
            use std::io::Seek;
            file.rewind()?;
            let restored = match publish(&folder, &new, &mut file, expected) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                result => result?,
            };
            record(home, &target, &restored)?;

            return Ok(());
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

fn publish(folder: &Path, name: &str, from: &mut fs::File, stamp: &FileStamp) -> io::Result<FileStamp> {
    let mut generated = None;
    files::write_generated_new(&folder.join(name), |to| {
        kuvo_os::files::copy_download_origin(from, to)?;
        if opened_file_stamp(from)? != *stamp || io::copy(from, to)? != stamp.size || opened_file_stamp(from)? != *stamp
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        generated = Some((to.try_clone()?, opened_file_stamp(to)?));
        Ok(())
    })?;
    let (file, mut expected) = generated.ok_or(io::ErrorKind::InvalidData)?;
    let actual = opened_file_stamp(&file)?;
    expected.changed_ns = actual.changed_ns;
    if actual != expected || opened_file_stamp(&open_payload_in(folder, name)?)? != actual {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(actual)
}

fn retire(home: &Path, kept: &mut [Deleted], at: usize) -> io::Result<()> {
    let entry = &mut kept[at];
    entry.until = 0;
    entry.signature = receipt(&key(home)?, &entry.signed_name(), entry.stamp.as_ref().unwrap());
    write(home, kept)?;
    kept[at].remove(home)?;
    Ok(())
}

fn read(home: &Path) -> io::Result<Vec<Deleted>> {
    let index = match open_payload_in(&home.join("run"), INDEX) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        result => result?,
    };
    let key = key(home)?;
    let folder = home.join(FOLDER);
    check_folder(&folder)?;
    let mut found = vec![];
    for mut entry in serde_json::from_reader::<_, Vec<Deleted>>(index)? {
        if entry.id.len() != 32
            || !entry.id.bytes().all(|b| b.is_ascii_hexdigit())
            || Path::new(&entry.original).file_name() != Some(entry.original.as_ref())
        {
            continue;
        }
        let file = match open_payload_in(&folder, &entry.id) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let stamp = opened_file_stamp(&file)?;
        if !entry.valid(&key, &stamp) {
            continue;
        }
        entry.stamp = Some(stamp);
        found.push(entry);
    }
    Ok(found)
}

fn write(home: &Path, kept: &[Deleted]) -> io::Result<()> {
    files::write_secret(&home.join("run").join(INDEX), &serde_json::to_vec(kept)?)
}

pub(super) fn delete(home: &Path, files: Vec<(String, FileStamp)>) -> io::Result<()> {
    let _guard = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    let folder = folder(home)?;
    let key = key(home)?;
    let mut kept = read(home)?;
    let dest = home.join(FOLDER);
    check_folder(&dest)?;
    files::create_private_dirs(&dest)?;
    for (original, stamp) in files {
        let mut file = open_payload_in(&folder, &original)?;
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let id = hex::encode(random);
        let saved = publish(&dest, &id, &mut file, &stamp)?;
        drop(file);
        let mut entry = Deleted {
            id,
            original,
            until: kuvo_store::now_ms() + WEEK,
            signature: String::new(),
            stamp: None,
        };
        entry.signature = receipt(&key, &entry.signed_name(), &saved);
        entry.stamp = Some(saved);
        kept.push(entry);
        write(home, &kept)?;
        if !remove(home, &kept.last().unwrap().original, &stamp)? {
            let at = kept.len() - 1;
            retire(home, &mut kept, at)?;
        }
    }
    Ok(())
}

pub(super) fn summary(home: &Path, now: i64) -> io::Result<Option<(u64, String)>> {
    let kept = read(home)?;
    let mut total = None;
    let mut revision = Sha256::new();
    for entry in kept.into_iter().filter(|e| e.until > now) {
        revision.update(entry.signature);
        *total.get_or_insert(0) += entry.stamp.unwrap().size;
    }
    Ok(total.map(|bytes| (bytes, hex::encode(revision.finalize()))))
}

pub(crate) fn undo(home: &Path, revision: &str) -> io::Result<()> {
    let _guard = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    let now = kuvo_store::now_ms();
    if !summary(home, now)?.is_some_and(|(_, id)| id == revision) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut kept = read(home)?;
    for at in 0..kept.len() {
        if kept[at].until <= now {
            continue;
        }
        kept[at].restore(home)?;
        retire(home, &mut kept, at)?;
    }
    write(home, &read(home)?)
}

pub(crate) fn expire(home: &Path, now: i64) -> io::Result<()> {
    let _guard = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    let mut changed = false;
    for entry in read(home)?.into_iter().filter(|e| e.until <= now) {
        changed |= entry.remove(home)?;
    }
    if changed {
        write(home, &read(home)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unchanged_copies_expire_after_seven_days() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let downloads = folder(home).unwrap();
        files::create_private_dirs(&downloads).unwrap();
        files::create_private_dirs(&home.join("run")).unwrap();
        for name in ["a", "b"] {
            let path = downloads.join(name);
            files::write_secret(&path, b"old").unwrap();
            record(
                home,
                &path,
                &opened_file_stamp(&open_payload_in(&downloads, name).unwrap()).unwrap(),
            )
            .unwrap();
        }
        let before = kuvo_store::now_ms();
        Inventory::read(home).unwrap().delete(home).unwrap();
        let entries = read(home).unwrap();
        assert_eq!(entries.len(), 2);
        let changed = home.join(FOLDER).join(&entries[0].id);
        files::write_secret(&changed, b"new").unwrap();
        expire(home, before + WEEK - 1).unwrap();
        assert_eq!(summary(home, before + WEEK - 1).unwrap().unwrap().0, 3);
        expire(home, entries[1].until).unwrap();
        assert!(summary(home, before).unwrap().is_none());
        assert_eq!(fs::read(changed).unwrap(), b"new");
        assert!(!home.join(FOLDER).join(&entries[1].id).exists());
    }
}
