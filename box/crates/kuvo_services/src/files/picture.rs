//! The picture on a composer's attachment tile (`kuvo/file/preview`). On a Mac the box makes a
//! PNG that covers the asked size, with `sips` for a picture and Quick Look for a PDF's first
//! page, kept in `library/previews` beside the Library's thumbnails, made once however many ask
//! at a time, and the newest 200 kept. Elsewhere a picture of a common type up to 25 MB is sent
//! as it is, and others have none.

use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, watch};

use super::FILE_LIMIT;
use super::preview::Kind;

pub(crate) const DEFAULT_WIDTH: u32 = 176;
pub(crate) const DEFAULT_HEIGHT: u32 = 120;
pub(crate) const SIDES: std::ops::RangeInclusive<u32> = 16..=1024;
/// How many made pictures are kept.
const KEPT: usize = 200;
const MAKING_TIMEOUT: Duration = Duration::from_secs(20);
/// Pictures sent as they are where the box can't make one.
const AS_THEY_ARE: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];

/// As JavaScript's `encodeURIComponent` leaves a value.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// How this computer makes a preview picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Maker {
    /// macOS's `sips` and Quick Look.
    Mac,
    /// None: a common picture is sent as it is.
    AsItIs,
}

/// A preview picture to send.
pub(crate) struct Picture {
    pub(crate) bytes: Vec<u8>,
    pub(crate) mime: &'static str,
}

type Making = watch::Receiver<Option<Option<Vec<u8>>>>;

#[derive(Clone)]
pub(crate) struct Previews {
    folder: PathBuf,
    maker: Maker,
    slots: Arc<Semaphore>,
    making: Arc<Mutex<HashMap<String, Making>>>,
}

fn extension_of(file: &Path) -> String {
    file.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase()
}

impl Previews {
    pub(crate) fn new(folder: PathBuf, maker: Maker) -> Self {
        Self {
            folder,
            maker,
            slots: Arc::new(Semaphore::new(2)),
            making: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Whether a picture of this file can plausibly be had.
    pub(crate) fn can(&self, file: &Path, kind: Kind, size: u64) -> bool {
        match self.maker {
            Maker::Mac => matches!(kind, Kind::Picture | Kind::Pdf),
            Maker::AsItIs => {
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

    /// The picture of a file that's there, covering `width` by `height`; none where the box can't
    /// make one.
    pub(crate) async fn of(
        &self,
        file: &Path,
        metadata: &Metadata,
        kind: Kind,
        (width, height): (u32, u32),
    ) -> Option<Picture> {
        if !self.can(file, kind, metadata.len()) {
            return None;
        }
        if self.maker == Maker::AsItIs {
            let mime = super::opened::mime_of(file);
            let file = file.to_owned();
            let bytes = tokio::task::spawn_blocking(move || fs::read(file))
                .await
                .ok()?
                .ok()?;
            return (bytes.len() as u64 <= FILE_LIMIT).then_some(Picture { bytes, mime });
        }
        let png = |bytes| Picture {
            bytes,
            mime: "image/png",
        };
        let key = cache_key(file, metadata, width, height);
        let kept = self.folder.join(format!("{key}.png"));
        if let Ok(bytes) = fs::read(&kept) {
            // Seen again: among the newest when the folder is pruned.
            if let Ok(handle) = fs::File::options().write(true).open(&kept) {
                let _ = handle.set_modified(SystemTime::now());
            }
            return Some(png(bytes));
        }

        let existing = self.making.lock().unwrap().get(&key).cloned();
        if let Some(mut making) = existing {
            while making.borrow().is_none() {
                making.changed().await.ok()?;
            }
            return making.borrow().as_ref().and_then(Clone::clone).map(png);
        }
        let (made, making) = watch::channel(None);
        self.making.lock().unwrap().insert(key.clone(), making);
        // Unmarked however this ends, a request given up on halfway included.
        let _unmark = Unmark {
            making: &self.making,
            key,
        };
        let permit = self.slots.acquire().await.ok();
        let bytes = match permit {
            Some(_) => self.make(file, kind, (width, height), &kept).await,
            None => None,
        };
        drop(permit);
        let _ = made.send(Some(bytes.clone()));
        bytes.map(png)
    }

    async fn make(
        &self,
        file: &Path,
        kind: Kind,
        (width, height): (u32, u32),
        kept: &Path,
    ) -> Option<Vec<u8>> {
        fs::create_dir_all(&self.folder).ok()?;
        let scratch = tempfile::Builder::new()
            .prefix(".making-")
            .tempdir_in(&self.folder)
            .ok()?;
        let source = file.to_string_lossy();
        let first = scratch.path().join("first.png");
        let first_text = first.to_string_lossy();
        let made = if kind == Kind::Pdf {
            let side = (2 * width.max(height)).to_string();
            let folder = scratch.path().to_string_lossy();
            run("/usr/bin/qlmanage", &["-t", "-s", &side, "-o", &folder, &source]).await?;
            let name = file.file_name()?.to_string_lossy().into_owned();
            fs::rename(scratch.path().join(format!("{name}.png")), &first).ok()?;
            first.clone()
        } else {
            let resample = match picture_size(&source).await {
                Some(size) => covering(size, (width, height)),
                None => ("-Z", (2 * width.max(height)).to_string()),
            };
            run(
                "/usr/bin/sips",
                &["-s", "format", "png", resample.0, &resample.1, &source, "--out", &first_text],
            )
            .await?;
            first.clone()
        };
        // Once more where the first wasn't the covering size (a page's own shape, a turned photo).
        let size = png_size(&fs::read(&made).ok()?)?;
        let made = if (size.0 == width && size.1 >= height) || (size.1 == height && size.0 >= width) {
            made
        } else {
            let covered = scratch.path().join("covered.png");
            let resample = covering(size, (width, height));
            run(
                "/usr/bin/sips",
                &[
                    "-s",
                    "format",
                    "png",
                    resample.0,
                    &resample.1,
                    &made.to_string_lossy(),
                    "--out",
                    &covered.to_string_lossy(),
                ],
            )
            .await?;
            covered
        };
        let bytes = fs::read(&made).ok()?;
        let (made_width, made_height) = png_size(&bytes)?;
        if made_width < width || made_height < height {
            return None;
        }
        fs::rename(&made, kept).ok()?;
        self.prune();
        Some(bytes)
    }

    /// Keeps the newest pictures only.
    fn prune(&self) {
        let mut kept: Vec<(SystemTime, PathBuf)> = fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".png"))
            .filter_map(|entry| {
                let metadata = entry.metadata().ok()?;
                metadata
                    .is_file()
                    .then(|| (metadata.modified().unwrap_or(UNIX_EPOCH), entry.path()))
            })
            .collect();
        if kept.len() <= KEPT {
            return;
        }
        kept.sort_by(|one, other| other.0.cmp(&one.0));
        for (_, old) in kept.into_iter().skip(KEPT) {
            let _ = fs::remove_file(old);
        }
    }
}

/// A picture no longer being made.
struct Unmark<'a> {
    making: &'a Mutex<HashMap<String, Making>>,
    key: String,
}

impl Drop for Unmark<'_> {
    fn drop(&mut self) {
        self.making.lock().unwrap().remove(&self.key);
    }
}

/// The `sips` resampling that makes a picture of `size` cover `width` by `height`.
fn covering((from_width, from_height): (u32, u32), (width, height): (u32, u32)) -> (&'static str, String) {
    // width / from_width >= height / from_height, without dividing.
    if u64::from(width) * u64::from(from_height) >= u64::from(height) * u64::from(from_width) {
        ("--resampleWidth", width.to_string())
    } else {
        ("--resampleHeight", height.to_string())
    }
}

/// A picture's size as `sips` reads it.
async fn picture_size(source: &str) -> Option<(u32, u32)> {
    let said = run("/usr/bin/sips", &["-g", "pixelWidth", "-g", "pixelHeight", source]).await?;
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

fn cache_key(file: &Path, metadata: &Metadata, width: u32, height: u32) -> String {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_millis());
    let inode = kuvo_os::files::inode(metadata);
    let digest = Sha256::digest(
        format!(
            "{}\0{}\0{modified}\0{inode}\0{width}x{height}",
            file.to_string_lossy(),
            metadata.len()
        )
        .as_bytes(),
    );
    hex::encode(&digest[..16])
}

/// A tool's output where it finished well in time.
async fn run(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(MAKING_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    output.status.success().then_some(output.stdout)
}
