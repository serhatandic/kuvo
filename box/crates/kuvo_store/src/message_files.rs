//! The files a message of yours carries, as its box says them to every client (#5557): each one's
//! name (never the folder it's kept in), kind, size, where it is (which of the message's `files`,
//! and its path on the message's computer) and where its `[name]` stands in the message's words.
//! The box decides which `[name]` is a file; clients draw what it says. Read on each transcript
//! read, a message's delivery and a queue listing, never kept in the transcript. A file's kind is
//! told by its name (and the type the message gave it), as a tile first says it.

use std::ops::Range;
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};

use crate::file_kinds::{self, Kind, Kinded};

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

/// Whether `row` is one of yours that says its files: not a box's own note, nor another kind.
pub fn carries(row: &Value) -> bool {
    row["type"] == "user" && row.pointer("/metadata/kuvo/note").is_none()
}

/// The parts a row keeps (`metadata.kuvo.parts`), where it keeps any.
pub fn kept_parts(metadata: Option<&Value>) -> Option<&Value> {
    metadata?.pointer("/kuvo/parts").filter(|parts| parts["words"].is_string())
}

/// A user row's `attachments`, said on it (an empty list where it carries none), read with
/// `parts` (its kept ones, else those read from its text). Others are left as they are.
pub async fn mark(row: &mut Value, parts: Option<&Value>) {
    if !carries(row) {
        return;
    }
    let files = row["files"].as_array().map_or(&[][..], Vec::as_slice);
    let said = of_message(row["text"].as_str().unwrap_or_default(), files, parts).await;
    row["attachments"] = json!(said);
}

/// The files a message carries: those it was sent with (`files`, as the engine keeps them or as a
/// queue holds them), then those its `parts` name as paths, each once, in the order their names
/// stand in the parts' words (its `text` without parts).
pub async fn of_message(text: &str, files: &[Value], parts: Option<&Value>) -> Vec<Attachment> {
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
        carried.push(Attachment { name, kind, kind_label: label, size, file: Some(n), path: path.clone(), written: None });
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
        carried.push(Attachment { name, kind, kind_label: label, size: size_on_disk(path).await, file: None, path: Some(path.to_owned()), written: None });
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
        let kept = home.path().join("dd13b45d");
        std::fs::create_dir_all(&kept).unwrap();
        let pdf = kept.join("kasım.pdf");
        std::fs::write(&pdf, vec![0u8; 3000]).unwrap();
        let pdf = pdf.to_string_lossy().into_owned();
        let words = "[kasım.pdf] read [Pasted Image.png] and [Image 3]";
        let picture = json!({ "mime": "image/png", "name": "Pasted Image.png", "source": { "type": "uri", "uri": "data:image/png;base64,AQIDBA==" } });
        let mut message = row(words, json!([picture]), json!({ "words": words, "paths": [pdf] }));
        let parts = kept_parts(message.get("metadata")).cloned();
        mark(&mut message, parts.as_ref()).await;
        assert_eq!(
            message["attachments"],
            json!([
                { "name": "kasım.pdf", "kind": "pdf", "kindLabel": "PDF", "size": 3000, "path": pdf, "written": { "start": 0, "end": 12 } },
                { "name": "Pasted Image.png", "kind": "picture", "kindLabel": "PNG", "size": 4, "file": 0, "written": { "start": 18, "end": 36 } },
            ])
        );
        // (A "[name]" that names no file is words.)
        assert_eq!(&words[0..12], "[kasım.pdf]");
    }

    #[tokio::test]
    async fn a_second_of_a_name_is_numbered_and_a_paste_is_never_a_files_name() {
        let words = "[notes (2).md] [notes.md] check:\n[a.log]";
        let pasted = json!([{ "start": 33, "end": words.len() }]);
        let parts = json!({ "words": words, "paths": ["/b/x/notes.md", "/b/y/notes.md", "/b/z/a.log"], "pasted": pasted });
        let said = of_message(words, &[], Some(&parts)).await;
        let at: Vec<(&str, Option<usize>)> = said.iter().map(|each| (each.path.as_deref().unwrap(), each.written.map(|written| written.start))).collect();
        assert_eq!(at, [("/b/y/notes.md", Some(0)), ("/b/x/notes.md", Some(15)), ("/b/z/a.log", None)]);
        assert_eq!(said[2].kind_label, "Log");
    }

    #[tokio::test]
    async fn a_note_and_an_agents_row_say_nothing_and_a_message_without_files_says_none() {
        let mut note = json!({ "type": "user", "text": "x", "metadata": { "kuvo": { "note": { "line": "Moved" } } } });
        mark(&mut note, None).await;
        assert!(note.get("attachments").is_none());
        let mut plain = json!({ "type": "user", "text": "see [this]" });
        mark(&mut plain, None).await;
        assert_eq!(plain["attachments"], json!([]));
    }
}
