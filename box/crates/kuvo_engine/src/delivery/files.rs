//! The files of a message to another computer. They're kept beside the message until that computer
//! has taken it. It brings them itself, in parts, on from where it stopped, so the message alone
//! goes again when a try fails.

use super::*;
use crate::attachments::{attachment_name, windows_name};
use kuvo_store::file_kinds::picture_mime;
use base64::engine::general_purpose::STANDARD;
use std::{future::Future, pin::Pin};

pub const FEATURE: &str = "delivery.files";
const MOST_FILE: u64 = 50 * 1024 * 1024;
const MOST_MESSAGE: u64 = 100 * 1024 * 1024;
/// What a computer without `FEATURE` takes, all in the message.
const OLDER_MOST: usize = 5 * 1024 * 1024;
/// How long a try waits for the files, well within the sender's wait for an answer.
const BRING_WAIT: Duration = Duration::from_secs(8);

/// Brings a file that another of your computers keeps for this one.
pub trait BringsFiles: Send + Sync {
    /// The file of that SHA-256, whole, somewhere in `folder`.
    fn bring<'a>(&'a self, from: &'a str, id: &'a str, size: u64, folder: &'a Path) -> Pin<Box<dyn Future<Output = io::Result<PathBuf>> + Send + 'a>>;
}

impl Engine {
    pub fn attach_file_source(&self, source: Arc<dyn BringsFiles>) {
        let _ = self.file_source.set(source);
    }
}

#[derive(Serialize, Deserialize)]
struct Kept {
    id: String,
    size: u64,
    /// Its kind, where it was given with the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mime: Option<String>,
}

fn kept(file: &Value) -> Option<Kept> {
    Kept::deserialize(&file["kept"]).ok().filter(|kept| valid_id(&kept.id))
}

fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn files(draft: &mut Value) -> &mut [Value] {
    draft.pointer_mut("/message/files").and_then(Value::as_array_mut).map_or(&mut [], Vec::as_mut_slice)
}

fn folder(store: &Path, key: &str) -> PathBuf {
    store.join("outgoing").join(key)
}

/// Whether a computer with these features brings a message's files itself. None: it hasn't been
/// heard from yet.
pub(super) fn brings(features: &[String]) -> Option<bool> {
    (!features.is_empty()).then(|| features.iter().any(|feature| feature == FEATURE))
}

/// The file kept under that SHA-256 for a computer a message waits for.
pub(crate) fn find(home: &Path, id: &str) -> Option<PathBuf> {
    let messages = std::fs::read_dir(home.join("run/owned-data/outgoing")).ok()?;
    messages.flatten().find_map(|message| std::fs::read_dir(message.path().join(id)).ok()?.flatten().map(|file| file.path()).find(|path| path.is_file()))
}

/// Keeps the files of `draft`, a message to `name`, as they are now, under the message's `key`. For
/// a computer that can't bring them (`brings`), they go in the message.
pub(super) async fn keep(store: &Path, key: &str, draft: &mut Value, name: &str, brings: bool) -> Result<(), Refusal> {
    let (folder, name) = (folder(store, key), name.to_owned());
    let mut given = files(draft).to_vec();
    let kept = tokio::task::spawn_blocking(move || {
        let (mut all, mut inline) = (0, 0);
        for file in &mut given {
            let uri = file["uri"].as_str().or_else(|| file["url"].as_str()).unwrap_or_default().to_owned();
            let said = file["name"].as_str().map(str::to_owned).or_else(|| Some(local(&uri)?.file_name()?.to_string_lossy().into_owned())).unwrap_or_else(|| "attachment".into());
            if !brings && uri.starts_with("data:") {
                inline += uri.len();
                continue;
            }
            let bytes = read(&uri, &said)?;
            let size = bytes.len() as u64;
            all += size;
            if all > MOST_MESSAGE {
                return Err(refused("These files together are over 100 MB, the most that can go to another computer with one message. Nothing was sent.".into()));
            }
            if !brings {
                let mime = picture_mime(&bytes).unwrap_or("application/octet-stream");
                let uri = format!("data:{mime};base64,{}", STANDARD.encode(bytes));
                inline += uri.len();
                *file = json!({"uri": uri, "name": said});
                continue;
            }
            let id = hex::encode(Sha256::digest(&bytes));
            let mime = uri.strip_prefix("data:").and_then(|rest| rest.split_once(';')).map(|(mime, _)| mime.to_owned());
            let path = folder.join(&id).join(attachment_name(&said));
            std::fs::create_dir_all(folder.join(&id)).and_then(|()| kuvo_store::files::write_atomic(&path, &bytes)).map_err(store_error)?;
            let uri = url::Url::from_file_path(&path).map(String::from).unwrap_or_default();
            *file = json!({"uri": uri, "name": said, "kept": Kept { id, size, mime }});
        }
        if inline > OLDER_MOST {
            return Err(refused(format!("{name} needs a newer Kuvo to take files over 5 MB. Update it there and send this again. Nothing was sent.")));
        }
        Ok(given)
    })
    .await
    .map_err(|error| store_error(io::Error::other(error)))??;
    if !kept.is_empty() {
        draft["message"]["files"] = kept.into();
    }
    Ok(())
}

fn refused(words: String) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, words)
}

fn local(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri).ok().filter(|uri| uri.scheme() == "file")?.to_file_path().ok()
}

fn read(uri: &str, name: &str) -> Result<Vec<u8>, Refusal> {
    let unread = || refused(format!("“{name}” couldn’t be read, so nothing was sent."));
    let fits = |size: u64| if size <= MOST_FILE { Ok(()) } else {
        Err(refused(format!("“{name}” is over 50 MB, the most a file to another computer can have. Nothing was sent.")))
    };
    if let Some((_, data)) = uri.strip_prefix("data:").and_then(|rest| rest.split_once(";base64,")) {
        let bytes = STANDARD.decode(data.trim()).map_err(|_| unread())?;
        return fits(bytes.len() as u64).map(|()| bytes);
    }
    let path = local(uri).ok_or_else(unread)?;
    let file = std::fs::metadata(&path).ok().filter(std::fs::Metadata::is_file).ok_or_else(unread)?;
    fits(file.len())?;
    std::fs::read(&path).map_err(|_| unread())
}

/// Whether the files of `draft` can go in the message, to a computer that can't bring them.
pub(super) fn fits(draft: &Value) -> bool {
    let files = draft.pointer("/message/files").and_then(Value::as_array);
    files.into_iter().flatten().filter_map(kept).map(|kept| kept.size).sum::<u64>() / 3 * 4 < OLDER_MOST as u64
}

/// `draft` with its files in it, for such a computer.
pub(super) async fn in_message(draft: &mut Value) -> Result<(), Refusal> {
    given_back(files(draft)).await
}

/// Whether `draft` has files its computer is to bring.
pub(super) fn waits(draft: &Value) -> bool {
    draft.pointer("/message/files").and_then(Value::as_array).is_some_and(|files| files.iter().any(|file| kept(file).is_some()))
}

/// The files of a message taken back or opened to edit, with their bytes: what's kept goes.
pub(super) async fn given_back(files: &mut [Value]) -> Result<(), Refusal> {
    for file in files {
        let Some(kept) = kept(file) else { continue };
        let unread = || Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "Its files couldn’t be read just now. Try again.");
        let path = file["uri"].as_str().and_then(local).ok_or_else(unread)?;
        let bytes = tokio::fs::read(&path).await.map_err(|_| unread())?;
        let mime = kept.mime.as_deref().or(picture_mime(&bytes)).unwrap_or("application/octet-stream");
        *file = json!({"uri": format!("data:{mime};base64,{}", STANDARD.encode(bytes)), "name": file["name"]});
    }
    Ok(())
}

/// A waiting message's files as its row says them: without where they're kept, which would be read
/// as a place on its conversation's computer.
pub(super) fn unplaced(draft: &Value, item: &mut Value) {
    if !waits(draft) {
        return;
    }
    if let Some(item) = item.as_object_mut() {
        item.remove("attached");
    }
    for said in item["attachments"].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
        if said.contains_key("file") {
            said.insert("uri".into(), Value::Null);
            said.remove("path");
        }
    }
}

/// A message that no longer waits needs its files no more.
pub(super) async fn forget(store: &Path, key: &str) {
    let _ = tokio::fs::remove_dir_all(folder(store, key)).await;
}

/// Clears what's kept for messages that don't wait any more: Kuvo stopped before it could.
pub(super) fn sweep(store: &Path) {
    for message in std::fs::read_dir(store.join("outgoing")).into_iter().flatten().flatten() {
        let waits = message.file_name().to_str().is_some_and(|key| !matches!(file(store, "outbox", key).try_exists(), Ok(false)));
        if !waits { let _ = std::fs::remove_dir_all(message.path()); }
    }
    // And what came of a file whose message never followed.
    let old = std::time::SystemTime::now() - Duration::from_secs(7 * 24 * 3600);
    for file in std::fs::read_dir(store.join("incoming")).into_iter().flatten().flatten() {
        let mut parts = std::fs::read_dir(file.path()).into_iter().flatten().flatten();
        if !parts.any(|part| part.metadata().and_then(|part| part.modified()).is_ok_and(|at| at > old)) {
            let _ = std::fs::remove_dir_all(file.path());
        }
    }
}

/// Brings the files `draft` names from the computer `from` into the conversation's own folder. A
/// refusal the sender tries again on, while they're on their way.
pub(super) async fn bring(engine: &Engine, from: crate::ComputerKey, session: &str, draft: &mut Value) -> Result<(), Refusal> {
    let on_the_way = || Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "Its files are still on their way.");
    let until = Instant::now() + BRING_WAIT;
    for file in files(draft) {
        let Some(kept) = kept(file) else { continue };
        let name = attachment_name(file["name"].as_str().unwrap_or_default());
        let name = if cfg!(windows) { windows_name(name) } else { name.to_owned() };
        let folder = engine.attachments_of(session).filter(|_| kept.size <= MOST_FILE)
            .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "That file can’t be brought here."))?.join(&kept.id[..12]);
        let target = folder.join(&name);
        // (On its own: a try that ends doesn't end the copy, and the next one finds it further on.)
        let bringing = tokio::spawn(one(engine.clone(), encode(&from), kept, target.clone()));
        if !matches!(tokio::time::timeout_at(until, bringing).await, Ok(Ok(Ok(())))) {
            return Err(on_the_way());
        }
        *file = json!({"uri": url::Url::from_file_path(&target).map(String::from).map_err(|()| on_the_way())?, "name": name});
    }
    Ok(())
}

async fn one(engine: Engine, from: String, kept: Kept, target: PathBuf) -> io::Result<()> {
    let _one = engine.turn(&format!("bring {}", kept.id)).await;
    if tokio::fs::metadata(&target).await.is_ok_and(|there| there.is_file()) {
        return Ok(());
    }
    let source = engine.file_source.get().ok_or(io::ErrorKind::NotConnected)?;
    // (In a folder of its own, gone once it's whole.)
    let parts = engine.home.join("run/owned-data/incoming").join(&kept.id);
    let whole = source.bring(&from, &kept.id, kept.size, &parts).await?;
    engine.keep_brought(&whole, &target).await?;
    let _ = tokio::fs::remove_dir(parts).await;
    Ok(())
}
