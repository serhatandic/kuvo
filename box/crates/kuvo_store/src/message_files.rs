//! The files a message of yours carries, as its box says them to every client (#5557): each one's
//! name (never the folder it's kept in), kind, size, where it is (which of the message's `files`,
//! and its path on the message's computer), the address a client opens it by (#5597) and where its
//! `[name]` stands in the message's words. The box decides which `[name]` is a file and which can
//! be opened; clients draw what it says. Read on each transcript read, a message's delivery and a
//! queue listing, never kept in the transcript. A file's kind is told by its name (and the type the
//! message gave it), as a tile first says it.

use std::ops::Range;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::{Value, json};

use crate::file_kinds::{self, Kind, Kinded};

/// The first three headings are written in new prompts. Older messages may use
/// the fourth heading or mark an individual path with the suffix.
pub const ATTACHED_HEADINGS: [&str; 4] = [
    "The attached files are on disk here (what's in them is in this message already):",
    "Open these attached files with your tools if you need them:",
    "These attached files stayed on the user's computer (they couldn't be read, or copied to this machine):",
    "These attached files stayed on the user's Mac (they couldn't be read, or copied to this machine):",
];
pub const UNSENT_SUFFIX: &str = " (on the user's Mac: it couldn't be copied to this machine)";

/// One file a message carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub name: String,
    pub kind: Kind,
    /// The words under its name ("PNG", "Rust", "Log").
    pub kind_label: String,
    /// Its bytes, where they can be told: on its computer's disk, or sent with the message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Which of the message's `files` it is (one it sent as a path alone has none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<usize>,
    /// Its full path on the message's computer (one sent with the message alone has none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The address a client opens it by, on a computer's disk (`file://`), as a queued message's
    /// `attached` says it: its own `file://` address as it was sent (not looked at), or its path's
    /// where that's in the box's folders and there ([`Kept`]). Always said, null where there's
    /// none: one carried in the message (its `file` is the message's file whose own bytes it is),
    /// or a path the box doesn't keep (gone, or never its own). A row from a box before says no
    /// `uri` at all.
    pub uri: Option<String>,
    /// Where its `[name]` stands in the message's words (the `words` of the parts it's read with:
    /// those kept, else those read from its text), as UTF-8 byte offsets, brackets included. None
    /// where its name isn't written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<Written>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Written {
    pub start: usize,
    pub end: usize,
}

/// Where a box keeps the files messages carry, for a client to open by address: its attachments
/// folder, and the Mac app's from before (`KUVO_MAC_ATTACHMENTS`). One rule for a sent message's
/// `uri` and a queued one's `attached`.
#[derive(Debug, Clone, Default)]
pub struct Kept {
    roots: Vec<PathBuf>,
}

impl Kept {
    /// The folders the box at `home` keeps files in.
    pub fn of_home(home: &Path) -> Kept {
        let legacy = std::env::var_os("KUVO_MAC_ATTACHMENTS").filter(|root| !root.is_empty()).map(PathBuf::from);
        Kept { roots: std::iter::once(home.join("attachments")).chain(legacy).collect() }
    }

    /// `path`'s `file://` address, where it's a file the box keeps (in one of its folders, there:
    /// never one a `..` takes out of them).
    pub async fn address(&self, path: &Path) -> Option<String> {
        let inside = self.roots.iter().any(|root| path.starts_with(root)) && !path.components().any(|part| part == std::path::Component::ParentDir);
        if !inside || !tokio::fs::metadata(path).await.is_ok_and(|file| file.is_file()) {
            return None;
        }
        url::Url::from_file_path(path).ok().map(String::from)
    }
}

/// Whether `uri` is a file kept on a computer's disk (`file://`), which a client opens by it; one
/// carried inline (`data:`) has its bytes in the message, never said again beside it.
pub fn on_disk(uri: &str) -> bool {
    uri.starts_with("file://")
}

/// A file a message carries inline, as it waits: its bytes stay in the copy at `path`, which is
/// kept as long as its conversation, and go into the message as it's given to its agent
/// ([`inline_bytes`]). So a queue is as small as its words, whatever is attached.
pub fn inline_at(path: &Path, mime: &str, name: Option<&str>) -> Option<Value> {
    let mut file = json!({ "uri": url::Url::from_file_path(path).ok()?.as_str(), "mime": mime, "inline": true });
    if let Some(name) = name {
        file["name"] = name.into();
    }
    Some(file)
}

/// The kind and the bytes (base64) of a file kept so. None for any other.
pub fn inline_bytes(file: &Value) -> Option<std::io::Result<(&str, String)>> {
    let uri = file["uri"].as_str().filter(|_| file["inline"] == true)?;
    let read = || {
        let path = url::Url::parse(uri).ok().and_then(|uri| uri.to_file_path().ok()).ok_or(std::io::ErrorKind::InvalidInput)?;
        kuvo_os::given_path::check(&path, None)?;
        Ok(STANDARD.encode(std::fs::read(path)?))
    };
    Some(read().map(|data| (file["mime"].as_str().unwrap_or("application/octet-stream"), data)))
}

/// Whether `row` is one of yours that says its files: not a box's own note, nor another kind.
pub fn carries(row: &Value) -> bool {
    row["type"] == "user" && row.pointer("/metadata/kuvo/note").is_none()
}

/// The parts a row keeps (`metadata.kuvo.parts`), where it keeps any.
pub fn kept_parts(metadata: Option<&Value>) -> Option<&Value> {
    metadata?.pointer("/kuvo/parts").filter(|parts| parts["words"].is_string())
}

/// A user row's `attachments`, said on it (an empty list where it carries none), read with
/// `parts` (its kept ones, else those read from its text), each addressed where `kept` has it.
/// Others are left as they are.
pub async fn mark(row: &mut Value, parts: Option<&Value>, kept: &Kept) {
    if !carries(row) {
        return;
    }
    let files = row["files"].as_array().map_or(&[][..], Vec::as_slice);
    let said = of_message(row["text"].as_str().unwrap_or_default(), files, parts, kept).await;
    row["attachments"] = json!(said);
}

/// The files a message carries: those it was sent with (`files`, as the engine keeps them or as a
/// queue holds them), then those its `parts` name as paths, each once, in the order their names
/// stand in the parts' words (its `text` without parts). Each one on disk says its address: one
/// sent by its `file://` address, that; one named by its path, the path's where `kept` has it.
pub async fn of_message(text: &str, files: &[Value], parts: Option<&Value>, kept: &Kept) -> Vec<Attachment> {
    let words = parts.and_then(|parts| parts["words"].as_str()).unwrap_or(text);
    let pasted: Vec<Range<usize>> = parts
        .and_then(|parts| parts["pasted"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|each| Some(each["start"].as_u64()? as usize..each["end"].as_u64()? as usize))
        .collect();
    let mut carried = Vec::new();
    let mut own: Vec<String> = Vec::new();
    for (n, file) in files.iter().enumerate() {
        let text_of = |key: &str| file.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
        let uri = file
            .pointer("/source/uri")
            .and_then(Value::as_str)
            .or_else(|| text_of("url"))
            .or_else(|| text_of("uri"));
        let path = uri.and_then(|uri| uri.strip_prefix("file://")).map(decoded);
        let name = text_of("name")
            .or_else(|| text_of("filename"))
            .map(str::to_owned)
            .or_else(|| path.clone())
            .map(|name| file_name(&name).to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Attachment".into());
        let mime = text_of("mime").unwrap_or_default().to_ascii_lowercase();
        let inline = text_of("data").or_else(|| uri.filter(|uri| uri.starts_with("data:")).and_then(|uri| uri.split_once(',')).map(|(_, data)| data));
        let picture = mime.starts_with("image/")
            || uri.is_some_and(|uri| uri.get(..11).is_some_and(|start| start.eq_ignore_ascii_case("data:image/")))
            || ((mime.is_empty() || mime == "application/octet-stream")
                && file_kinds::by_name(&name).is_some_and(|known| known.kind == Kind::Picture));
        // (A picture with nothing to draw it from isn't shown, as before.)
        if picture && uri.is_none() && inline.is_none() {
            continue;
        }
        let size = match (&path, inline) {
            (Some(path), _) => size_on_disk(path).await,
            (None, Some(data)) => Some(data.trim_end_matches('=').len() as u64 * 3 / 4),
            (None, None) => None,
        };
        let Kinded { kind, label, .. } = kind_of(&name, &mime, picture);
        let uri = uri.filter(|uri| on_disk(uri)).map(str::to_owned);
        carried.push(Attachment { name, kind, kind_label: label, size, file: Some(n), path: path.clone(), uri, written: None });
        own.extend(path);
    }
    let paths = parts.and_then(|parts| parts["paths"].as_array()).into_iter().flatten().filter_map(Value::as_str);
    for path in paths {
        if own.iter().any(|each| each == path) {
            continue;
        }
        own.push(path.to_owned());
        // (Never the folder its box keeps it in: that's where it is, not what it's called.)
        let name = file_name(path).to_owned();
        let Kinded { kind, label, .. } = kind_of(&name, "", false);
        let uri = kept.address(Path::new(path)).await;
        carried.push(Attachment { name, kind, kind_label: label, size: size_on_disk(path).await, file: None, path: Some(path.to_owned()), uri, written: None });
    }
    written(words, &pasted, &mut carried);
    carried.sort_by_key(|each| each.written.map_or(usize::MAX, |written| written.start));
    carried
}

/// Where each file's `[name]` stands in `words`: a name stands once for each file (a second
/// "notes.md" is "[notes (2).md]"), its own name first for every file, then a numbered one, so a
/// file called "notes (2).md" keeps its own. What was pasted is never a file's name.
fn written(words: &str, pasted: &[Range<usize>], carried: &mut [Attachment]) {
    let in_paste = |at: usize| pasted.iter().any(|each| each.contains(&at));
    let mut tokens: Vec<(Range<usize>, &str)> = Vec::new();
    for (start, _) in words.match_indices('[') {
        let Some(end) = words[start + 1..].find([']', '[', '\n']).filter(|end| words.as_bytes()[start + 1 + end] == b']') else { continue };
        if !in_paste(start) {
            tokens.push((start..start + end + 2, &words[start + 1..start + 1 + end]));
        }
    }
    let mut taken = vec![false; tokens.len()];
    for exact in [true, false] {
        for each in carried.iter_mut().filter(|each| each.written.is_none()) {
            let matches = |token: &str| if exact { token == each.name } else { is_numbered(token, &each.name) };
            if let Some(t) = (0..tokens.len()).find(|&t| !taken[t] && matches(tokens[t].1)) {
                taken[t] = true;
                each.written = Some(Written { start: tokens[t].0.start, end: tokens[t].0.end });
            }
        }
    }
}

/// Whether `token` is `name` numbered, as a box names a second of it ("notes (2).md").
fn is_numbered(token: &str, name: &str) -> bool {
    let (stem, extension) = match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => (&name[..at], &name[at..]),
        _ => (name, ""),
    };
    token
        .strip_prefix(stem)
        .and_then(|rest| rest.strip_suffix(extension))
        .and_then(|rest| rest.strip_prefix(" (")?.strip_suffix(')'))
        .and_then(|number| (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())).then(|| number.parse::<u32>().ok()).flatten())
        .is_some_and(|number| number >= 2)
}

fn kind_of(name: &str, mime: &str, picture: bool) -> Kinded {
    if let Some(known) = file_kinds::by_name(name).filter(|known| !picture || known.kind == Kind::Picture) {
        return known;
    }
    if picture {
        let label = file_kinds::extension_of(name).map_or_else(|| "Picture".to_owned(), |extension| extension.to_uppercase());
        return file_kinds::kinded(Kind::Picture, label);
    }
    match mime {
        "application/pdf" => file_kinds::kinded(Kind::Pdf, "PDF"),
        mime if mime.starts_with("text/") => file_kinds::kinded(Kind::Text, "Text"),
        _ => file_kinds::other(name),
    }
}

/// A path's last part, by either separator (a path from a Windows computer has backslashes).
fn file_name(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

async fn size_on_disk(path: &str) -> Option<u64> {
    kuvo_os::given_path::check(Path::new(path), None).ok()?;
    tokio::fs::metadata(Path::new(path)).await.ok().filter(|metadata| metadata.is_file()).map(|metadata| metadata.len())
}

/// A `file://` address's path, its `%xx` escapes undone.
fn decoded(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let Some(byte) = path.get(at + 1..at + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            at += 3;
            continue;
        }
        out.push(bytes[at]);
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str, files: Value, parts: Value) -> Value {
        json!({ "type": "user", "id": "msg_1", "text": text, "files": files, "metadata": { "kuvo": { "parts": parts } } })
    }

    #[tokio::test]
    async fn a_message_says_its_files_named_by_their_file_kinded_and_where_their_names_stand() {
        let home = tempfile::tempdir().unwrap();
        let kept = home.path().join("attachments/ses_a");
        std::fs::create_dir_all(&kept).unwrap();
        let pdf = kept.join("kasım.pdf");
        std::fs::write(&pdf, vec![0u8; 3000]).unwrap();
        let address = url::Url::from_file_path(&pdf).unwrap().to_string();
        let pdf = pdf.to_string_lossy().into_owned();
        let words = "[kasım.pdf] read [Pasted Image.png] and [Image 3]";
        let picture = json!({ "mime": "image/png", "name": "Pasted Image.png", "source": { "type": "uri", "uri": "data:image/png;base64,AQIDBA==" } });
        let mut message = row(words, json!([picture]), json!({ "words": words, "paths": [pdf] }));
        let parts = kept_parts(message.get("metadata")).cloned();
        mark(&mut message, parts.as_ref(), &Kept::of_home(home.path())).await;
        assert_eq!(
            message["attachments"],
            json!([
                { "name": "kasım.pdf", "kind": "pdf", "kindLabel": "PDF", "size": 3000, "path": pdf, "uri": address, "written": { "start": 0, "end": 12 } },
                { "name": "Pasted Image.png", "kind": "picture", "kindLabel": "PNG", "size": 4, "file": 0, "uri": null, "written": { "start": 18, "end": 36 } },
            ])
        );
        // (A "[name]" that names no file is words.)
        assert_eq!(&words[0..12], "[kasım.pdf]");
    }

    // Each file says the address a client opens it by, as a queued message's `attached` says it
    // (#5597): one sent by its `file://` address, that; one named by a path the box keeps, the
    // path's; never one carried inline (its bytes are the message's file's), nor a path the box
    // doesn't keep, nor one of its that's gone, nor one a `..` takes out of its folders.
    #[tokio::test]
    async fn each_file_on_disk_says_its_address_and_none_other_does() {
        let home = tempfile::tempdir().unwrap();
        let kept = home.path().join("attachments/ses_a");
        std::fs::create_dir_all(&kept).unwrap();
        let notes = kept.join("my notes.md");
        std::fs::write(&notes, "# hi").unwrap();
        let elsewhere = home.path().join("project/plan.md");
        std::fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
        std::fs::write(&elsewhere, "plan").unwrap();
        let gone = kept.join("gone.log");
        let climbed = kept.join("../../project/plan.md");
        let sent = "file:///Users/me/shot%201.png";
        let files = json!([
            { "mime": "image/png", "name": "shot 1.png", "source": { "type": "uri", "uri": sent } },
            { "mime": "image/png", "name": "Image 1.png", "url": "data:image/png;base64,AQID" },
        ]);
        let paths = [&notes, &elsewhere, &gone, &climbed].map(|path| path.to_string_lossy().into_owned());
        let words = "[shot 1.png] [Image 1.png] [my notes.md] [plan.md] [gone.log] [plan (2).md]";
        let parts = json!({ "words": words, "paths": paths });
        let said = of_message(words, files.as_array().unwrap(), Some(&parts), &Kept::of_home(home.path())).await;
        let addresses: Vec<Option<&str>> = said.iter().map(|each| each.uri.as_deref()).collect();
        let notes = url::Url::from_file_path(&notes).unwrap().to_string();
        assert!(notes.ends_with("/my%20notes.md"), "{notes}");
        assert_eq!(addresses, [Some(sent), None, Some(notes.as_str()), None, None, None], "{said:?}");
    }

    #[tokio::test]
    async fn a_second_of_a_name_is_numbered_and_a_paste_is_never_a_files_name() {
        let words = "[notes (2).md] [notes.md] check:\n[a.log]";
        let pasted = json!([{ "start": 33, "end": words.len() }]);
        let parts = json!({ "words": words, "paths": ["/b/x/notes.md", "/b/y/notes.md", "/b/z/a.log"], "pasted": pasted });
        let said = of_message(words, &[], Some(&parts), &Kept::default()).await;
        let at: Vec<(&str, Option<usize>)> = said.iter().map(|each| (each.path.as_deref().unwrap(), each.written.map(|written| written.start))).collect();
        assert_eq!(at, [("/b/y/notes.md", Some(0)), ("/b/x/notes.md", Some(15)), ("/b/z/a.log", None)]);
        assert_eq!(said[2].kind_label, "Log");
    }

    #[tokio::test]
    async fn a_note_and_an_agents_row_say_nothing_and_a_message_without_files_says_none() {
        let mut note = json!({ "type": "user", "text": "x", "metadata": { "kuvo": { "note": { "line": "Moved" } } } });
        mark(&mut note, None, &Kept::default()).await;
        assert!(note.get("attachments").is_none());
        let mut plain = json!({ "type": "user", "text": "see [this]" });
        mark(&mut plain, None, &Kept::default()).await;
        assert_eq!(plain["attachments"], json!([]));
    }
}
