//! This computer's Library index (`library/log.jsonl`) and its owned images.

use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use jiff::Timestamp;
use kuvo_store::format::ObjectFormat;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use crate::artifacts::{
    kinds::{basename, extension, strip_folder_prefix, type_of},
    policy::useful_file,
    store::{COPY_LIMIT, Clock, stamp, system_clock},
};

pub(crate) const LIBRARY_INDEX_FORMAT: ObjectFormat = ObjectFormat::additive("Library index");
/// Images are never evicted while referenced. When full, a new image keeps its source path.
pub const IMAGE_STORE_LIMIT: u64 = 5 * 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryKind { Image, Document, Page, Other }

impl LibraryKind {
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "image" => Some(Self::Image),
            "document" => Some(Self::Document),
            "page" => Some(Self::Page),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum How { Shown, Generated, Attached }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub path: String,
    #[serde(rename = "originalPath", default, skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
    pub name: String,
    pub kind: LibraryKind,
    #[serde(rename = "type")]
    pub mime: String,
    pub how: How,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Handover {
    pub path: String,
    pub how: How,
    pub bot: Option<String>,
    pub session: Option<String>,
    pub group: Option<String>,
    pub message: Option<String>,
    pub part: Option<String>,
    pub at: Option<Timestamp>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub source: Option<String>,
    pub kind: Option<LibraryKind>,
    pub query: Option<String>,
    pub hidden: bool,
}

/// The library's files are kept as the artifact store keeps its own.
pub use crate::artifacts::store::StoreError as LibraryStoreError;


pub(crate) fn library_kind(path: &str) -> LibraryKind {
    match extension(path).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "svg" | "bmp" | "tiff" | "tif" | "avif" => LibraryKind::Image,
        "html" | "htm" => LibraryKind::Page,
        "pdf" | "doc" | "docx" | "rtf" | "pages" | "odt" | "md" | "markdown" | "txt" => LibraryKind::Document,
        _ => LibraryKind::Other,
    }
}

/// Whether a file handed over belongs in the Library: a useful file, never a bot's own memory
/// (`MEMORY.md` and `memory/`), job or group notes.
pub fn handed_over(path: &str, bots: Option<&Path>) -> bool {
    if !useful_file(path) { return false; }
    if let Some(bots) = bots && let Some(inside) = strip_folder_prefix(path, &bots.to_string_lossy()) {
        let parts: Vec<&str> = inside.split(std::path::MAIN_SEPARATOR).collect();
        if (parts.len() == 2 && matches!(parts[1], "MEMORY.md" | "job.json")) || matches!(parts.get(1), Some(&"groups" | &"memory")) {
            return false;
        }
    }
    true
}

/// Extract an HTML page's `<title>...</title>` from its first 64 KiB.
pub fn title_of(path: &str) -> Option<String> {
    let mut buf = vec![0u8; 64 * 1024];
    let n = File::open(path).ok()?.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    let lower = text.to_ascii_lowercase();
    let open = lower.find("<title")?;
    let gt = lower[open..].find('>')? + open + 1;
    let close = lower[gt..].find("</title>")? + gt;
    let unescaped = text[gt..close]
        .replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
        .replace("&quot;", "\"").replace("&#39;", "'");
    let collapsed = unescaped.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then(|| collapsed.chars().take(120).collect())
}

pub(crate) fn matches_library(
    filter: &Filter,
    name: &str,
    kind: LibraryKind,
    bot: Option<&str>,
    is_hidden: bool,
    bot_name: impl Fn(&str) -> Option<String>,
    computer: &str,
) -> bool {
    if is_hidden != filter.hidden || filter.kind.is_some_and(|k| k != kind) { return false; }
    if let Some(source) = filter.source.as_deref().filter(|&s| s != "all")
        && ((source == "you" && bot.is_some()) || (source != "you" && bot != Some(source)))
    {
        return false;
    }
    let query = filter.query.as_deref().unwrap_or("").to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() { return true; }
    let who = bot.map_or_else(|| "you".to_owned(), |id| bot_name(id).unwrap_or_default());
    let haystack = format!("{name}\n{who}\n{computer}").to_lowercase();
    words.iter().all(|w| haystack.contains(w))
}

struct Inner {
    root: PathBuf,
    bots: Option<PathBuf>,
    clock: Clock,
    items: HashMap<String, Item>,
    lines: usize,
    journal_length: u64,
    journal_uncertain: bool,
    changes: broadcast::Sender<Item>,
    images: Option<Images>,
}

#[derive(Default)]
struct Images {
    by_hash: HashMap<String, Blob>,
    bytes: u64,
}

struct Blob {
    path: PathBuf,
    size: u64,
}

/// Only files named by this store are managed or rebased.
fn blob_hash(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let (hash, ext) = name.split_once('.')?;
    (hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && library_kind(&format!("image.{ext}")) == LibraryKind::Image).then_some(hash)
}

#[derive(Clone)]
pub struct LibraryStore { inner: Arc<Mutex<Inner>> }

impl LibraryStore {
    pub fn open(root: impl AsRef<Path>, bots: Option<PathBuf>, clock: Option<Clock>) -> Result<Self, LibraryStoreError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        let (changes, _) = broadcast::channel(256);
        let mut inner = Inner {
            root, bots,
            clock: clock.unwrap_or_else(|| Arc::new(system_clock)),
            items: HashMap::new(),
            lines: 0,
            journal_length: 0,
            journal_uncertain: false,
            changes,
            images: None,
        };
        inner.load()?;
        Ok(Self { inner: Arc::new(Mutex::new(inner)) })
    }

    pub fn id_of(path: &str) -> String { format!("lib_{}", &hex::encode(Sha256::digest(path.as_bytes()))[..24]) }
    pub fn subscribe(&self) -> broadcast::Receiver<Item> { self.inner.lock().unwrap().changes.subscribe() }
    pub fn get(&self, id: &str) -> Option<Item> { self.inner.lock().unwrap().items.get(id).cloned() }

    pub fn hand(&self, handover: Handover) -> Option<Item> {
        let mut inner = self.inner.lock().unwrap();
        if inner.journal_uncertain { return None; }
        if !Path::new(&handover.path).is_absolute() || !handed_over(&handover.path, inner.bots.as_deref()) {
            return None;
        }
        let (id, kind) = (Self::id_of(&handover.path), library_kind(&handover.path));
        let at = stamp(handover.at.unwrap_or_else(|| (inner.clock)()));
        if inner.items.get(&id).is_some_and(|known| known.at > at) { return None; }
        let name = (kind == LibraryKind::Page).then(|| title_of(&handover.path)).flatten()
            .unwrap_or_else(|| basename(&handover.path).to_owned());
        let item = Item {
            id: id.clone(),
            mime: type_of(&handover.path, false).to_owned(),
            path: handover.path,
            original_path: None,
            name, kind,
            how: handover.how,
            bot: handover.bot,
            session: handover.session,
            group: handover.group,
            message: handover.message,
            part: handover.part,
            at,
            hidden: None,
        };
        let mut item = item;
        if kind == LibraryKind::Image {
            inner.keep_image(&mut item);
            // A repeated handover may arrive after the original has disappeared, or while the
            // store is full. In neither case discard the copy already kept for this item.
            if item.original_path.is_none()
                && let Some(known) = inner.items.get(&id)
                && known.original_path.is_some()
                && Path::new(&known.path).is_file()
            {
                item.path = known.path.clone();
                item.original_path = known.original_path.clone();
            }
        }
        inner.commit(item)
    }

    pub fn hide(&self, id: &str, hidden: bool) -> Option<Item> {
        let mut inner = self.inner.lock().unwrap();
        if inner.journal_uncertain { return None; }
        if inner.items.get(id)?.hidden.is_some() == hidden {
            return inner.items.get(id).cloned();
        }
        let now = stamp((inner.clock)());
        let mut item = inner.items.get(id)?.clone();
        item.hidden = hidden.then_some(now);
        if !hidden && item.kind == LibraryKind::Image
            && (item.original_path.is_none() || !Path::new(&item.path).is_file())
        {
            // A hidden row remembers its digest, but does not pin the blob. If
            // another visible row still owns it, putting this row back is free.
            if let Some(original) = item.original_path.take() { item.path = original; }
            inner.keep_image(&mut item);
        }
        inner.commit(item)
    }

    /// Backfill old visible images, committing each item independently. The committed item
    /// is the checkpoint; there is no cursor that could skip an image after a restart.
    /// Missing sources and failed copies can be retried at a later startup.
    pub fn backfill_images(&self) -> usize { self.backfill_images_batch(usize::MAX) }

    /// As above, but stop at a bounded number of successful migrations. Each image releases
    /// the store lock before the next so normal Library traffic can proceed during backfill.
    pub fn backfill_images_batch(&self, limit: usize) -> usize {
        let mut ids: Vec<_> = {
            let mut inner = self.inner.lock().unwrap();
            if inner.journal_uncertain { return 0; }
            inner.images();
            inner.items.values().filter(|item| item.kind == LibraryKind::Image && item.hidden.is_none())
                .map(|item| item.id.clone()).collect()
        };
        ids.sort();
        let mut migrated = 0;
        for id in ids {
            if migrated == limit { break; }
            let mut inner = self.inner.lock().unwrap();
            let Some(mut item) = inner.items.get(&id).cloned() else { continue };
            if item.hidden.is_some() || item.original_path.is_some() && Path::new(&item.path).is_file() { continue; }
            if inner.keep_image(&mut item) && inner.commit(item).is_some() { migrated += 1; }
        }
        migrated
    }

    pub fn store_bytes(&self) -> u64 { self.inner.lock().unwrap().images().bytes }

    pub fn list(&self, filter: &Filter, bot_name: impl Fn(&str) -> Option<String>, computer: &str) -> Vec<Item> {
        let inner = self.inner.lock().unwrap();
        let mut out: Vec<Item> = inner.items.values()
            .filter(|i| matches_library(filter, &i.name, i.kind, i.bot.as_deref(), i.hidden.is_some(), &bot_name, computer))
            .cloned().collect();
        out.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.id.cmp(&a.id)));
        out
    }

    pub fn sources(&self) -> (Vec<String>, bool) {
        let inner = self.inner.lock().unwrap();
        let (mut bots, mut you) = (BTreeSet::new(), false);
        for item in inner.items.values().filter(|i| i.hidden.is_none()) {
            if let Some(bot) = &item.bot { bots.insert(bot.clone()); } else { you = true; }
        }
        (bots.into_iter().collect(), you)
    }
}

fn encode_item(item: &Item) -> io::Result<String> {
    let Value::Object(fields) = serde_json::to_value(item).map_err(io::Error::other)? else { unreachable!() };
    serde_json::to_string(&LIBRARY_INDEX_FORMAT.encode(fields)).map_err(io::Error::other)
}

impl Inner {
    /// Build the inventory lazily, off the startup path. An interruption after the blob
    /// was published but before its index record was committed leaves an orphan, not a
    /// broken entry. Reclaim these (and interrupted atomic-write drafts) on next use.
    fn images(&mut self) -> &mut Images {
        if self.images.is_none() {
            let mut images = Images::default();
            let folder = self.root.join("images");
            let used: std::collections::HashSet<_> = self.items.values()
                .filter(|item| item.original_path.is_some() && item.hidden.is_none()).map(|item| PathBuf::from(&item.path)).collect();
            for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
                let path = entry.path();
                let Some(hash) = blob_hash(&path) else {
                    if !self.journal_uncertain && entry.file_name().to_string_lossy().starts_with(".kuvo-write-") { let _ = fs::remove_file(path); }
                    continue;
                };
                if !self.journal_uncertain && !used.contains(&path) && fs::remove_file(&path).is_ok() { continue; }
                if let Ok(meta) = entry.metadata() && meta.is_file() {
                    images.bytes = images.bytes.saturating_add(meta.len());
                    images.by_hash.insert(hash.to_owned(), Blob { path, size: meta.len() });
                }
            }
            self.images = Some(images);
        }
        self.images.as_mut().unwrap()
    }

    fn keep_image(&mut self, item: &mut Item) -> bool {
        let original = item.original_path.as_deref().unwrap_or(&item.path);
        if !fs::metadata(original).is_ok_and(|meta| meta.is_file() && meta.len() <= COPY_LIMIT) { return false; }
        let Ok(file) = File::open(original) else { return false };
        if !file.metadata().is_ok_and(|meta| meta.is_file() && meta.len() <= COPY_LIMIT) { return false; }
        // A changing source must not defeat the size limit. Buffer only the maximum
        // file that the Library can serve; this lets duplicate/full-store checks happen
        // before writing a new blob, without ever exceeding the disk budget.
        let mut bytes = Vec::new();
        if file.take(COPY_LIMIT + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > COPY_LIMIT { return false; }
        let hash = hex::encode(Sha256::digest(&bytes));
        let folder = self.root.join("images");
        let home = self.root.parent().unwrap_or(&self.root).to_owned();
        let images = self.images();
        let path = if let Some(blob) = images.by_hash.get(&hash)
            && blob.path.is_file()
        {
            if kuvo_store::files::seal_file(&blob.path).is_err() { return false; }
            blob.path.clone()
        } else {
            if let Some(old) = images.by_hash.remove(&hash) { images.bytes = images.bytes.saturating_sub(old.size); }
            let size = bytes.len() as u64;
            if images.bytes.saturating_add(size) > IMAGE_STORE_LIMIT { return false; }
            let path = folder.join(format!("{hash}.{}", extension(original)));
            if kuvo_store::once::write(&home, &path, &bytes, [PathBuf::from(original)]).is_err() {
                // Publishing may have succeeded before the final directory sync failed.
                // Count that file against the limit until startup reclaims it.
                if let Ok(meta) = fs::metadata(&path) && meta.is_file() {
                    images.bytes = images.bytes.saturating_add(meta.len());
                    images.by_hash.insert(hash, Blob { path, size: meta.len() });
                }
                return false;
            }
            images.bytes += size;
            images.by_hash.insert(hash, Blob { path: path.clone(), size });
            path
        };
        item.original_path = Some(original.to_owned());
        item.path = path.to_string_lossy().into_owned();
        true
    }

    fn release_image(&mut self, item: &Item) {
        if item.original_path.is_none() || self.items.values().any(|other| other.original_path.is_some() && other.hidden.is_none() && other.path == item.path) {
            return;
        }
        let path = Path::new(&item.path);
        let Some(hash) = blob_hash(path) else { return };
        if path.parent() != Some(self.root.join("images").as_path()) { return; }
        let images = self.images();
        if fs::remove_file(path).is_ok() || !path.exists() {
            if let Some(blob) = images.by_hash.remove(hash) { images.bytes = images.bytes.saturating_sub(blob.size); }
        }
    }

    fn commit(&mut self, item: Item) -> Option<Item> {
        if self.journal_uncertain { return None; }
        if self.write(&item).is_err() {
            // The append could have reached the disk before its final sync failed.
            // Refuse further mutations and reclamation until a strict restart read
            // identifies the authoritative prefix.
            self.journal_uncertain = true;
            return None;
        }
        if let Some(previous) = self.items.insert(item.id.clone(), item.clone()) {
            self.release_image(&previous);
        }
        if self.lines > 1000 && self.lines > self.items.len() * 2 { self.compact(); }
        let _ = self.changes.send(item.clone());
        Some(item)
    }

    fn write(&mut self, item: &Item) -> io::Result<()> {
        let path = self.root.join("log.jsonl");
        let line = format!("{}\n", encode_item(item)?);
        kuvo_store::files::append_journal_line(&path, &mut self.journal_length, line.as_bytes())?;
        self.lines += 1;
        Ok(())
    }

    fn compact(&mut self) {
        let file = self.root.join("log.jsonl");
        let mut bytes = 0;
        let res = kuvo_store::files::write_generated(&file, |out| {
            for item in self.items.values() {
                let line = format!("{}\n", encode_item(item)?);
                out.write_all(line.as_bytes())?;
                bytes += line.len() as u64;
            }
            Ok(())
        });
        if res.is_ok() {
            self.lines = self.items.len();
            self.journal_length = bytes;
        } else {
            // Replacement may have happened even though its barrier failed.
            self.journal_uncertain = true;
        }
    }

    fn require_no_unindexed_images(&self) -> io::Result<()> {
        match fs::read_dir(self.root.join("images")) {
            Ok(entries) => for entry in entries {
                if blob_hash(&entry?.path()).is_some() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "Library images exist without their index"));
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn load(&mut self) -> Result<(), LibraryStoreError> {
        let file = self.root.join("log.jsonl");
        let Some(bytes) = kuvo_store::files::read(&file)? else {
            // A missing index beside existing copies is ambiguous (including
            // old installations that lost their first index write). Preserve
            // those bytes, rather than declaring them orphans.
            self.require_no_unindexed_images()?;
            // Publish the empty authoritative index before creating any blobs.
            kuvo_store::files::write_new(&file, &[])?;
            return Ok(());
        };
        let prefix = kuvo_store::files::complete_journal_prefix(&bytes);
        self.journal_length = prefix.len() as u64;
        for line in prefix.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
            self.lines += 1;
            let saved: Value = serde_json::from_slice(line).map_err(io::Error::other)?;
            let decoded = LIBRARY_INDEX_FORMAT.decode(saved)?;
            let mut item: Item = serde_json::from_value(Value::Object(decoded.fields)).map_err(io::Error::other)?;
            // The Library is portable: its copied files live below its own root, never
            // below the old computer's home from a restored index.
            if item.original_path.is_some() {
                let name = basename(&item.path);
                if blob_hash(Path::new(name)).is_some() {
                    item.path = self.root.join("images").join(name).to_string_lossy().into_owned();
                }
            }
            if item.id.is_empty() || item.path.is_empty() || item.at.is_empty() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid Library entry").into());
            }
            self.items.insert(item.id.clone(), item);
        }
        if self.items.is_empty() {
            self.require_no_unindexed_images()?;
        }
        // Validate every complete record before modifying the interrupted tail.
        // This also seals a complete but previously unacknowledged last append.
        if prefix.len() != bytes.len() {
            kuvo_store::files::write_atomic(&file, prefix)?;
        } else {
            kuvo_store::files::seal_file(&file)?;
        }
        Ok(())
    }
}
