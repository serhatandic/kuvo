//! The picture on a composer's attachment tile (`kuvo/file/preview`). On a Mac the box makes a
//! PNG of exactly the asked size (scaled to cover it, then cropped: a picture about its middle, a
//! PDF's first page from its top), with `sips` and Quick Look, kept in `library/previews` beside
//! the Library's thumbnails: made once however many ask at a time, a failed making remembered,
//! the newest 200 kept. Elsewhere a picture of a common type up to 50 MB is sent as it is
//! unless a paired client asks for a scaled tile. Other files have none.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use super::FILE_LIMIT;
use super::opened::Opened;
use super::preview::Kind;
use crate::pictures::{
    Flights, Scratch, ThumbnailPlatform, blocking, digest, prune, run_tool, scratch, version_of,
};

pub(crate) const DEFAULT_WIDTH: u32 = 176;
pub(crate) const DEFAULT_HEIGHT: u32 = 120;
pub(crate) const SIDES: std::ops::RangeInclusive<u32> = 16..=1024;
/// How many made pictures are kept.
const KEPT: usize = 200;
/// Pictures sent as they are where the box can't make one.
const AS_THEY_ARE: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];
const SIPS: &str = "/usr/bin/sips";

/// As JavaScript's `encodeURIComponent` leaves a value.
pub(crate) const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// A preview picture to send.
pub(crate) struct Picture {
    pub(crate) bytes: Vec<u8>,
    pub(crate) mime: &'static str,
}

#[derive(Clone)]
pub(crate) struct Previews {
    folder: PathBuf,
    platform: ThumbnailPlatform,
    flights: Flights<Option<Vec<u8>>>,
}

fn extension_of(file: &Path) -> String {
    file.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase()
}

impl Previews {
    pub(crate) fn new(folder: PathBuf, platform: ThumbnailPlatform) -> Self {
        Self {
            folder,
            platform,
            flights: Flights::new(2),
        }
    }

    /// Whether a picture of this file can plausibly be had.
    pub(crate) fn can(&self, file: &Path, kind: Kind, size: u64) -> bool {
        match self.platform {
            ThumbnailPlatform::MacOs => matches!(kind, Kind::Picture | Kind::Pdf),
            ThumbnailPlatform::Other => {
                size <= FILE_LIMIT && AS_THEY_ARE.contains(&extension_of(file).as_str())
            }
        }
    }

    /// The address a tile fetches the picture of this file from, at the tile's size.
    pub(crate) fn address(file: &Path) -> Option<String> {
        let uri = url::Url::from_file_path(file).ok()?;
        Some(format!(
            "kuvo/file/preview?uri={}&w={DEFAULT_WIDTH}&h={DEFAULT_HEIGHT}",
            utf8_percent_encode(uri.as_str(), COMPONENT)
        ))
    }

    pub(super) fn sends_original(&self) -> bool {
        self.platform == ThumbnailPlatform::Other
    }

    /// The picture of `file` (opened as `opened`), of `width` by `height`; none
    /// where the box can't make one.
    pub(crate) async fn of(
        &self,
        file: &Path,
        opened: Opened,
        kind: Kind,
        (width, height): (u32, u32),
    ) -> Option<Picture> {
        let Opened { file: handle, metadata, path, copy } = opened;
        let _copy = copy;
        if !self.can(file, kind, metadata.len()) {
            return None;
        }
        if self.sends_original() {
            let mime = super::opened::mime_of(file);
            let bytes = blocking(move || {
                let mut bytes = Vec::new();
                handle.take(FILE_LIMIT + 1).read_to_end(&mut bytes).ok()?;
                (bytes.len() as u64 <= FILE_LIMIT).then_some(bytes)
            })
            .await
            .flatten()?;
            return Some(Picture { bytes, mime });
        }
        // Files edited in place can keep their size, inode and modification
        // time. A tile must be made again when its pixels changed anyway.
        let version = if kind == Kind::Picture && metadata.len() <= FILE_LIMIT {
            blocking(move || {
                use sha2::{Digest, Sha256};
                let mut hash = Sha256::new();
                std::io::copy(&mut handle.take(FILE_LIMIT + 1), &mut hash).ok()?;
                Some(hex::encode(hash.finalize()))
            }).await.flatten()?
        } else {
            version_of(&metadata)
        };
        let key = digest(&format!(
            "{}\0{}\0{width}x{height}",
            file.to_string_lossy(),
            version
        ));
        let look = || {
            let (folder, key) = (self.folder.clone(), key.clone());
            async move { blocking(move || kept(&folder, &key)).await.flatten() }
        };
        let made = self
            .flights
            .get(&key, look, || async {
                let made = make(&self.folder, &path, kind, (width, height)).await;
                let (folder, key) = (self.folder.clone(), key.clone());
                let place = made.as_ref().map(|(_, place, _)| place.clone());
                blocking(move || keep(&folder, &key, place)).await;
                made.map(|(_, _, bytes)| bytes)
            })
            .await?;
        Some(Picture {
            bytes: made,
            mime: "image/png",
        })
    }
}

/// What's kept for a key: the picture made, or that none could be (`<key>.none`). Seen again,
/// it's among the newest when the folder is pruned.
fn kept(folder: &Path, key: &str) -> Option<Option<Vec<u8>>> {
    let picture = folder.join(format!("{key}.png"));
    let failed = folder.join(format!("{key}.none"));
    let (seen, found) = match fs::read(&picture) {
        Ok(bytes) => (picture, Some(bytes)),
        Err(_) if failed.is_file() => (failed, None),
        Err(_) => return None,
    };
    if let Ok(handle) = File::options().write(true).open(&seen) {
        // Setting cache file modification times requires SystemTime.
        let _ = handle.set_modified(SystemTime::now());
    }
    Some(found)
}

/// Keeps a made picture, or that none could be made, and prunes the folder.
fn keep(folder: &Path, key: &str, made: Option<PathBuf>) {
    let _ = match made {
        Some(made) => fs::rename(made, folder.join(format!("{key}.png"))),
        None => fs::write(folder.join(format!("{key}.none")), b""),
    };
    // Pruning compares native SystemTime modification times.
    prune(folder, KEPT, SystemTime::now());
}

/// A picture of exactly `width` by `height` made of a picture or a PDF's first page: the folder
/// it was made in, where it is there, and its bytes.
async fn make(
    folder: &Path,
    file: &Path,
    kind: Kind,
    (width, height): (u32, u32),
) -> Option<(Scratch, PathBuf, Vec<u8>)> {
    let scratch = scratch(folder).await?;
    let source = file.to_string_lossy();
    // The picture it's made of, and that one's size: the file's own, or a first picture of it.
    let first = scratch.path().join("first.png");
    let out = first.to_string_lossy();
    let known = if kind == Kind::Pdf {
        let side = (2 * width.max(height)).to_string();
        let into = scratch.path().to_string_lossy();
        run_tool("/usr/bin/qlmanage", &["-t", "-s", &side, "-o", &into, &source]).await?;
        let name = file.file_name()?.to_string_lossy().into_owned();
        let made = scratch.path().join(format!("{name}.png"));
        let first = first.clone();
        blocking(move || fs::rename(made, first)).await?.ok()?;
        None
    } else {
        let size = picture_size(file).await;
        if size.is_none() {
            let side = (2 * width.max(height)).to_string();
            run_tool(SIPS, &["-s", "format", "png", "-Z", &side, &source, "--out", &out]).await?;
        }
        size
    };
    let (from, size) = match known {
        Some(size) => (&source, size),
        None => (&out, read_size(&first).await?),
    };
    // Scaled to cover the size and cut to it, at once: a page from its top, a picture about its
    // middle.
    let made = scratch.path().join("cut.png");
    let resample = covering(size, (width, height));
    let (h, w) = (height.to_string(), width.to_string());
    let mut args = vec!["-s", "format", "png", resample.0, &resample.1, "--cropToHeightWidth", &h, &w];
    if kind == Kind::Pdf {
        // (`sips` reads an offset of 0 as "the middle".)
        args.extend(["--cropOffset", "1", "0"]);
    }
    let to = made.to_string_lossy();
    args.extend([&**from, "--out", &*to]);
    run_tool(SIPS, &args).await?;
    let kept = scratch.path().join("made.png");
    let bytes = blocking({
        let (made, kept) = (made.clone(), kept.clone());
        move || {
            fs::rename(&made, &kept).ok()?;
            fs::read(&kept).ok()
        }
    })
    .await
    .flatten()?;
    if png_size(&bytes)? != (width, height) {
        return None;
    }
    Some((scratch, kept, bytes))
}

/// A PNG file's size; none for another kind of picture.
async fn read_size(file: &Path) -> Option<(u32, u32)> {
    let file = file.to_owned();
    blocking(move || {
        let mut start = [0; 24];
        File::open(file).ok()?.read_exact(&mut start).ok()?;
        png_size(&start)
    })
    .await
    .flatten()
}

/// The `sips` resampling that makes a picture of `size` cover `width` by `height`.
fn covering(
    (from_width, from_height): (u32, u32),
    (width, height): (u32, u32),
) -> (&'static str, String) {
    // width / from_width >= height / from_height, without dividing.
    if u64::from(width) * u64::from(from_height) >= u64::from(height) * u64::from(from_width) {
        ("--resampleWidth", width.to_string())
    } else {
        ("--resampleHeight", height.to_string())
    }
}

/// A picture's size: a PNG's own word for it, another kind's as `sips` reads it.
async fn picture_size(file: &Path) -> Option<(u32, u32)> {
    if let Some(size) = read_size(file).await {
        return Some(size).filter(|(width, height)| *width > 0 && *height > 0);
    }
    let said = run_tool(SIPS, &["-g", "pixelWidth", "-g", "pixelHeight", &file.to_string_lossy()]).await?;
    let said = String::from_utf8_lossy(&said);
    let value = |name: &str| {
        said.lines()
            .find_map(|line| line.trim().strip_prefix(name)?.trim().parse::<u32>().ok())
    };
    Some((value("pixelWidth:")?, value("pixelHeight:")?))
        .filter(|(width, height)| *width > 0 && *height > 0)
}

/// A PNG's width and height, from its header.
pub(crate) fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.get(12..16) != Some(b"IHDR") {
        return None;
    }
    let number = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    Some((number(16)?, number(20)?))
}
