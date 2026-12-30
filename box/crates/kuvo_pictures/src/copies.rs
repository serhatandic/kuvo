use super::{Picture, SAME, SOURCE, Size, Source};
use kuvo_os::files::{self, PinnedDirectory};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Mutex,
};

const LIMIT: u64 = 128 * 1024 * 1024;
const COUNT: usize = 128;
const MAX_FILE: u64 = 51 * 1024 * 1024;
// Serialize requests for the same file (several steps may show it). Unrelated
// images can travel together. Never hold the publication lock across a request.
static READING: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
static PUBLISH: Mutex<()> = Mutex::new(());

/// Inside a peer directory, so the existing roster cleanup also retires these.
#[derive(Clone)]
pub struct Copies(PathBuf);

fn key(name: &str) -> String {
    hex::encode(&Sha256::digest(name.as_bytes())[..16])
}

fn directory(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|meta| files::plain_directory(path, &meta))
}

fn private(path: &Path) -> io::Result<()> {
    if !path.try_exists()? {
        // Only create this level. A concurrent removal mustn't recreate a peer.
        if let Err(error) = fs::create_dir(path)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
    }
    if !directory(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    files::restrict_folder(path)
}

impl Copies {
    pub fn at(peer: &Path) -> Self {
        Self(peer.join("pictures-v1"))
    }

    fn folder(&self, session: Option<&str>) -> PathBuf {
        self.0.join(session.map_or_else(|| "files".into(), key))
    }

    /// The resident calls this on removal from the owner's setup list, including
    /// changes made on another computer while the app was closed.
    pub fn forget(&self, session: &str) {
        let folder = self.folder(Some(session));
        if self.present() && directory(&self.0) && directory(&folder) {
            let _ = fs::remove_dir_all(folder);
        }
    }

    fn present(&self) -> bool {
        self.0
            .parent()
            .is_some_and(|peer| peer.parent().is_some_and(directory) && directory(peer))
    }

    fn prepare(&self, folder: &Path) -> io::Result<files::FileStamp> {
        if !self.present() {
            return Err(io::ErrorKind::NotFound.into());
        }
        private(&self.0)?;
        private(folder)?;
        files::file_stamp(folder)
    }

    // Holding the folder handle during a network read would prevent removal on Windows.
    // Reopen only the very same directory, even if somebody recreated the path.
    fn reopen(&self, folder: &Path, previous: &files::FileStamp) -> Option<PinnedDirectory> {
        if !self.present() || !directory(&self.0) {
            return None;
        }
        let dir = PinnedDirectory::open(folder).ok()?;
        let now = files::file_stamp(folder).ok()?;
        (now.device == previous.device
            && now.file == previous.file
            && now.created_ns == previous.created_ns)
            .then_some(dir)
    }

    /// Every use calls the owner. A missing, unreadable or damaged copy is a
    /// normal first read. A refusal or disconnect never serves stale bytes.
    pub fn read<E>(
        &self,
        session: Option<&str>,
        address: &str,
        size: Size,
        request: impl FnOnce(Option<String>) -> Result<(Vec<u8>, Option<String>), E>,
    ) -> Result<Picture, E> {
        let name = key(address);
        let _read = READING[Sha256::digest(address)[0] as usize % READING.len()]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let folder = self.folder(session);
        let stamp = self.prepare(&folder).ok();
        let full = format!("{name}.full");
        let thumb = format!("{name}.thumb");
        let saved = stamp.as_ref().and_then(|stamp| {
            let dir = self.reopen(&folder, stamp)?;
            if size != Size::Original
                && let Some(picture) = load(&dir, &thumb)
            {
                return Some(picture);
            }
            load(&dir, &full)
        });
        let known = saved.as_ref().map(|p| match p.source {
            Some(source) => hex::encode(source.digest),
            None => hex::encode(Sha256::digest(&p.bytes)),
        });
        let (bytes, mime) = request(known).inspect_err(|_| {
            if let Some(stamp) = &stamp
                && self.reopen(&folder, stamp).is_some()
            {
                let _ = fs::remove_dir(&folder); // Only if still empty.
            }
        })?;
        if bytes.is_empty()
            && let Some(mut saved) = saved
            && let Some(kind) = mime.as_deref().and_then(|s| s.strip_suffix(SAME))
        {
            // In particular the owner's executable bit can have changed independently.
            saved.mime = Some(kind.to_owned());
            return Ok(saved);
        }
        let source = mime
            .as_deref()
            .and_then(|s| s.split_once(SOURCE))
            .and_then(|(_, text)| Source::parse(text));
        let mut picture = Picture {
            bytes,
            mime,
            source,
        };
        if let Some(stamp) = stamp {
            let _lock = PUBLISH.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(dir) = self.reopen(&folder, &stamp) {
                // A miss supersedes the other size too, except when opening the
                // original for the first time after seeing this very thumbnail.
                let file = if source.is_some() {
                    let _ = dir.remove_file(&full);
                    &thumb
                } else {
                    if let Some(small) = load(&dir, &thumb)
                        && small.source.is_none_or(|s| {
                            s.digest != <[u8; 32]>::from(Sha256::digest(&picture.bytes))
                        })
                    {
                        let _ = dir.remove_file(&thumb);
                    }
                    &full
                };
                if picture.bytes.is_empty() || self.keep(&dir, &folder, file, &mut picture).is_err()
                {
                    let _ = dir.remove_file(file);
                    drop(dir);
                    let _ = fs::remove_dir(&folder);
                }
            }
        }
        Ok(picture)
    }

    fn keep(
        &self,
        dir: &PinnedDirectory,
        folder: &Path,
        file: &str,
        picture: &mut Picture,
    ) -> io::Result<()> {
        let data = &mut picture.bytes;
        let length = data.len();
        // Footer for a reduced picture: original digest, dimensions and byte
        // count. Authenticate that metadata against accidental corruption too.
        if let Some(source) = picture.source {
            data.extend(source.digest);
            data.extend(source.width.to_be_bytes());
            data.extend(source.height.to_be_bytes());
            data.extend(source.size.to_be_bytes());
            data.extend(Sha256::digest(&*data));
        }
        let result = dir
            .check()
            .and_then(|()| self.make_room(&folder.join(file), data.len() as u64))
            .and_then(|()| dir.publish(file, data, true));
        data.truncate(length);
        result
    }

    fn make_room(&self, next: &Path, size: u64) -> io::Result<()> {
        if size > MAX_FILE {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut total = size;
        let mut older = Vec::new();
        for scope in fs::read_dir(&self.0)? {
            let scope = scope?.path();
            if !directory(&scope) {
                continue;
            }
            for entry in fs::read_dir(&scope)? {
                let path = entry?.path();
                let meta = path.symlink_metadata()?;
                if path == next || !files::plain_file(&path, &meta) {
                    continue;
                }
                total += meta.len();
                older.push((meta.modified()?, path, meta.len()));
            }
        }
        older.sort_unstable();
        let mut count = older.len();
        for (_, path, len) in older {
            if total <= LIMIT && count < COUNT {
                break;
            }
            fs::remove_file(&path)?;
            if path.parent() != next.parent() {
                let _ = fs::remove_dir(path.parent().unwrap());
            }
            total -= len;
            count -= 1;
        }
        Ok(())
    }
}

fn load(dir: &PinnedDirectory, file: &str) -> Option<Picture> {
    let handle = dir.open_file(file).ok()?;
    let mut bytes = Vec::new();
    handle.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_FILE {
        return None;
    }
    let source = if file.ends_with(".thumb") {
        let end = bytes.len().checked_sub(80)?;
        let footer = &bytes[end..];
        if Sha256::digest(&bytes[..end + 48])[..] != footer[48..] {
            return None;
        }
        let source = Source {
            digest: footer[..32].try_into().ok()?,
            width: u32::from_be_bytes(footer[32..36].try_into().ok()?),
            height: u32::from_be_bytes(footer[36..40].try_into().ok()?),
            size: u64::from_be_bytes(footer[40..48].try_into().ok()?),
        };
        bytes.truncate(end);
        Some(source)
    } else {
        None
    };
    Some(Picture {
        bytes,
        mime: None,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_after_removal_cannot_bring_the_conversation_back() {
        let peer = tempfile::tempdir().unwrap();
        let copies = Copies::at(peer.path());
        let picture = copies
            .read(Some("one"), "file", Size::Chat, |_| {
                copies.forget("one");
                Ok::<_, ()>((vec![1], None))
            })
            .unwrap();
        assert_eq!(picture.bytes, [1]);
        assert!(!copies.folder(Some("one")).exists());
    }

    #[test]
    fn the_byte_limit_counts_every_size_and_conversation() {
        let peer = tempfile::tempdir().unwrap();
        let copies = Copies::at(peer.path());
        for id in ["first", "second", "third"] {
            let folder = copies.folder(Some(id));
            copies.prepare(&folder).unwrap();
            fs::File::create(folder.join("one.full"))
                .unwrap()
                .set_len(48 * 1024 * 1024)
                .unwrap();
        }
        copies
            .read(None, "file", Size::Chat, |_| Ok::<_, ()>((vec![1], None)))
            .unwrap();
        let size: u64 = fs::read_dir(&copies.0)
            .unwrap()
            .flat_map(|e| fs::read_dir(e.unwrap().path()).unwrap())
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum();
        assert_eq!(size, 96 * 1024 * 1024 + 1);
        assert!(size < LIMIT);
    }

    #[test]
    fn a_damaged_thumbnail_cannot_ask_for_an_empty_reply() {
        let peer = tempfile::tempdir().unwrap();
        let copies = Copies::at(peer.path());
        let mime = Source::of(b"original", 2000, 1200).content_type("image/png");
        let read = || {
            copies
                .read(None, "file", Size::Chat, |known| {
                    assert!(known.is_none());
                    Ok::<_, ()>((vec![1], Some(mime.clone())))
                })
                .unwrap()
        };
        read();
        let file = copies.folder(None).join(format!("{}.thumb", key("file")));
        let mut bytes = fs::read(&file).unwrap();
        bytes[0] ^= 1;
        fs::write(file, bytes).unwrap();
        assert_eq!(read().bytes, [1]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_cannot_send_picture_writes_or_cleanup_out_of_the_peer() {
        let peer = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let copies = Copies::at(peer.path());
        files::symlink(elsewhere.path(), &copies.0, true).unwrap();
        let folder = copies.folder(Some("one"));
        fs::create_dir(&folder).unwrap();
        copies
            .read(Some("one"), "file", Size::Chat, |_| {
                Ok::<_, ()>((vec![1], None))
            })
            .unwrap();
        copies.forget("one");
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }
}
