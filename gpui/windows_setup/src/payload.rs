//! The app as the setup carries it: one version's folder, whole, packed. A line says which version
//! it is and how big it is unpacked (`kuvo-app/1 0.8.0 181273600`); the folder follows, as a
//! zstd-packed tar.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const KIND: &str = "kuvo-app/1";
/// How far back packing looks for what repeats: 64 MB, which unpacking then keeps in memory.
const WINDOW: u32 = 26;
/// The longest the first line gets.
const LINE: usize = 200;

/// The app this program was built carrying; nothing in a build made without one.
#[cfg(carries_the_app)]
pub const CARRIED: &[u8] = include_bytes!(env!("KUVO_SETUP_PAYLOAD"));
#[cfg(not(carries_the_app))]
pub const CARRIED: &[u8] = &[];

/// A packed app, its first line read.
#[derive(Clone, Copy, Debug)]
pub struct Payload<'a> {
    pub version: &'a str,
    /// How many bytes its files take once unpacked.
    pub bytes: u64,
    packed: &'a [u8],
}

impl<'a> Payload<'a> {
    pub fn read(data: &'a [u8]) -> io::Result<Self> {
        let wrong = || io::Error::new(io::ErrorKind::InvalidData, "this setup carries no app");
        let end = data.iter().take(LINE).position(|byte| *byte == b'\n').ok_or_else(wrong)?;
        let mut words = std::str::from_utf8(&data[..end]).map_err(|_| wrong())?.split(' ');
        let (Some(KIND), Some(version), Some(bytes), None) = (words.next(), words.next(), words.next(), words.next()) else { return Err(wrong()) };
        let bytes = bytes.parse().map_err(|_| wrong())?;
        if !kuvo_installed_app::version::valid(version) {
            return Err(wrong());
        }
        Ok(Self { version, bytes, packed: &data[end + 1..] })
    }

    /// Unpacks the version's folder into `folder`, which is made. `go_on` hears how many bytes have
    /// been unpacked, and answers whether to go on; an error where not.
    pub fn unpack(&self, folder: &Path, go_on: &mut dyn FnMut(u64) -> bool) -> io::Result<()> {
        struct Counted<'d, R> {
            from: R,
            read: u64,
            go_on: &'d mut dyn FnMut(u64) -> bool,
        }
        impl<R: Read> Read for Counted<'_, R> {
            fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
                let count = self.from.read(into)?;
                self.read += count as u64;
                if (self.go_on)(self.read) { Ok(count) } else { Err(io::Error::other("stopped")) }
            }
        }
        fs::create_dir_all(folder)?;
        let mut unpacked = zstd::Decoder::with_buffer(self.packed)?;
        unpacked.window_log_max(WINDOW)?;
        let mut archive = tar::Archive::new(Counted { from: unpacked, read: 0, go_on });
        for entry in archive.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            // (Plain files inside the folder, and nothing else: no links, no way out.)
            if !entry.header().entry_type().is_file() || !path.components().all(|part| matches!(part, Component::Normal(_))) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "this setup’s app isn’t packed as it should be"));
            }
            let path = folder.join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            // (Written here, so a full disk or a refusal comes back as Windows said it.)
            let size = entry.size();
            let mut file = fs::File::create(path)?;
            if io::copy(&mut entry, &mut file)? != size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            // (On the disk before it's switched to: the power may go right after.)
            file.sync_all()?;
        }
        // (To its end, where its checksum is checked.)
        io::copy(&mut archive.into_inner(), &mut io::sink()).map(drop)
    }
}

/// Packs a version's folder (`kuvo.exe`, `launcher.exe`, `box-release\…`) for the setup to carry.
pub fn pack(version: &str, folder: &Path, mut to: impl Write) -> io::Result<()> {
    if !kuvo_installed_app::version::valid(version) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{version} isn’t a version")));
    }
    let mut files = Vec::new();
    listed(folder, Path::new(""), &mut files)?;
    let mut bytes = 0;
    for file in &files {
        bytes += fs::metadata(folder.join(file))?.len();
    }
    writeln!(to, "{KIND} {version} {bytes}")?;
    let mut packed = zstd::Encoder::new(to, 19)?;
    packed.include_checksum(true)?;
    // (Its largest file is tens of megabytes: what repeats across it is worth a wider look.)
    packed.window_log(WINDOW)?;
    let mut archive = tar::Builder::new(packed);
    for file in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(fs::metadata(folder.join(&file))?.len());
        header.set_mode(0o644);
        archive.append_data(&mut header, &file, fs::File::open(folder.join(&file))?)?;
    }
    archive.into_inner()?.finish()?.flush()
}

/// Every file in `folder`, by its path in it, in an order that's always the same.
fn listed(folder: &Path, under: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries = fs::read_dir(folder.join(under))?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = under.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            listed(folder, &path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed() -> Vec<u8> {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("box-release")).unwrap();
        fs::write(folder.path().join("kuvo.exe"), vec![7; 300_000]).unwrap();
        fs::write(folder.path().join("box-release/boxes.json"), "{}").unwrap();
        let mut packed = Vec::new();
        pack("0.8.0-beta.61", folder.path(), &mut packed).unwrap();
        packed
    }

    #[test]
    fn the_app_comes_out_as_it_went_in_and_says_how_far_it_is() {
        let packed = packed();
        let payload = Payload::read(&packed).unwrap();
        assert_eq!((payload.version, payload.bytes), ("0.8.0-beta.61", 300_002));
        let folder = tempfile::tempdir().unwrap();
        let mut last = 0;
        payload
            .unpack(&folder.path().join("new"), &mut |done| {
                last = done;
                true
            })
            .unwrap();
        assert_eq!(fs::read(folder.path().join("new/kuvo.exe")).unwrap(), vec![7; 300_000]);
        assert_eq!(fs::read_to_string(folder.path().join("new/box-release/boxes.json")).unwrap(), "{}");
        assert!(last >= payload.bytes, "{last}");
    }

    #[test]
    fn a_cancelled_setup_stops_unpacking() {
        let packed = packed();
        let folder = tempfile::tempdir().unwrap();
        let stopped = Payload::read(&packed).unwrap().unpack(folder.path(), &mut |done| done < 100_000);
        assert!(stopped.is_err());
        assert!(fs::read_dir(folder.path()).unwrap().all(|file| file.unwrap().metadata().unwrap().len() < 300_000), "nothing after that is written");
    }

    #[test]
    fn a_download_that_was_cut_short_or_changed_is_never_installed() {
        let packed = packed();
        let folder = tempfile::tempdir().unwrap();
        let mut changed = packed.clone();
        let at = changed.len() - 6;
        changed[at] ^= 0xff;
        for broken in [&packed[..packed.len() - 20], &changed] {
            Payload::read(broken).unwrap().unpack(folder.path(), &mut |_| true).unwrap_err();
        }
        assert!(Payload::read(b"").is_err());
        assert!(Payload::read(b"kuvo-app/1 ..\\.. 5\n").is_err());
    }
}
