//! The pictures a conversation shows, as both apps find them (KuvoClient's `ConversationPictures`,
//! PROTOCOL.md, "show_file"): those a message of yours carried, or sent as paths; and those a
//! finished step brought to show you: an image it made (`generate_image`), a file it showed you
//! (`kuvo_show_file`) that's a picture, a page's screenshot it took to show you
//! (`kuvo_browser_screenshot` with `show`). A step's own screenshots, taken for itself,
//! stay in its step. Their bytes come with the message (`data:`), or from the conversation's
//! computer (`kuvo/file`), never by a path on this one.

use std::sync::Arc;

pub use kuvo_pictures::{thumbnail, SIDE as THUMB_SIDE};

use base64::Engine as _;
use serde_json::Value;

use crate::messages::UserMessage;
use crate::paths;
use crate::shown_files::{self, FileKind};

/// One picture in a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// The same for as long as the conversation has it: "<message>#<n>" for a message's nth file,
    /// "<message>@<path>" for one it sent as a path, "<step>-<n>" for a step's nth output,
    /// "<step>-shown" for a file shown.
    pub id: String,
    pub source: Source,
    /// Its name, where the message or step gives one.
    pub name: Option<String>,
    /// The words the agent showed it with.
    pub caption: Option<String>,
}

/// Where a picture's bytes are. (Each picture is read by its own id: the same path shown again
/// later, changed since, is read again.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// In the message itself: a `data:` address, or its base64 alone (shared, not copied: a photo's
    /// is megabytes).
    Inline(Arc<Inline>),
    /// A file on the conversation's computer: its `file://` address.
    File(String),
    /// A file on this computer, sent from here: a message of yours on its way (or whose copy
    /// came without it), drawn from what you sent until its box's copy has it.
    Local(std::path::PathBuf),
}

/// Keep an attachment with its message instead of copying its base64 into a
/// second data URL. Other pictures, such as a URL in Markdown, carry it here.
#[derive(Debug, PartialEq, Eq)]
pub enum Inline {
    Address(String),
    Attached { files: Arc<[Value]>, index: usize },
}

impl Inline {
    pub fn encoded(&self) -> Option<&str> {
        match self {
            Self::Address(url) => Some(url),
            Self::Attached { files, index } => {
                let file = files.get(*index)?;
                embedded(file).or_else(|| part_of(file).uri)
            }
        }
    }
}

fn embedded(file: &Value) -> Option<&str> {
    file.get("data")?.as_str().filter(|data| !data.is_empty())
}

/// The pictures among the files a message of yours sent from here (`files`, in the order sent),
/// as its box's copy will name them (`<message>#<n>`), read from this computer meanwhile.
pub fn of_sending(message: &str, files: &[std::path::PathBuf]) -> Vec<Picture> {
    files
        .iter()
        .enumerate()
        .filter(|(_, path)| is_picture_path(&path.to_string_lossy()))
        .map(|(n, path)| Picture {
            id: format!("{message}#{n}"),
            source: Source::Local(path.clone()),
            name: path.file_name().map(|name| name.to_string_lossy().into_owned()),
            caption: None,
        })
        .collect()
}

/// The pictures among the files a waiting message went with (`attached`, as its box's queue says
/// them), read from its box, each known by its address (`<message>@<uri>`): `attached` leaves out
/// what the message carried inline, so its places aren't the box's copy's `#<n>`.
pub fn of_queued(message: &str, attached: &[crate::parts::File]) -> Vec<Picture> {
    attached
        .iter()
        .filter(|file| is_picture_path(file.name.as_deref().unwrap_or(&file.uri)))
        .map(|file| Picture { id: format!("{message}@{}", file.uri), source: Source::File(file.uri.clone()), name: file.name.clone(), caption: None })
        .collect()
}

/// Whether a file is a picture, by its name.
pub fn is_picture_path(path: &str) -> bool {
    shown_files::guess_type(path).0 == FileKind::Picture
}

/// A file's `file://` address, each part of its path escaped.
pub fn file_uri(path: &str) -> String {
    let encode = |path: &str| path.split('/').map(paths::segment).collect::<Vec<_>>().join("/");
    // The path belongs to the file's computer, not necessarily the platform of this client.
    let bytes = path.as_bytes();
    if matches!(bytes, [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic()) {
        let path = path.replace('\\', "/");
        return format!("file:///{}:{}", &path[..1], encode(&path[2..]));
    }
    if let Some(unc) = path.strip_prefix("\\\\") {
        let unc = unc.replace('\\', "/");
        if let Some((host, rest)) = unc.split_once('/') {
            return format!("file://{host}/{}", encode(rest));
        }
    }
    format!("file://{}", encode(path))
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// What a file part of a message says of itself: its address, its name (as it's called, else the
/// last part of a `file://` address), its type, and whether it's a picture.
pub(crate) struct Part<'a> {
    pub uri: Option<&'a str>,
    pub name: Option<String>,
    pub mime: String,
    pub is_picture: bool,
}

pub(crate) fn part_of(file: &Value) -> Part<'_> {
    let uri = file.pointer("/source/uri").and_then(Value::as_str).or_else(|| file.get("url").and_then(Value::as_str));
    let name = text(file, "name").or_else(|| text(file, "filename")).or_else(|| uri.filter(|uri| uri.starts_with("file://")).and_then(|uri| uri.rsplit('/').next()).map(percent_decoded));
    let mime = text(file, "mime").unwrap_or_default().to_ascii_lowercase();
    let is_picture = mime.starts_with("image/")
        || uri.is_some_and(|uri| uri.get(..11).is_some_and(|start| start.eq_ignore_ascii_case("data:image/")))
        || ((mime.is_empty() || mime == "application/octet-stream") && name.as_deref().is_some_and(is_picture_path));
    Part { uri, name, mime, is_picture }
}

/// The pictures a message of yours carried, in order, then those it sent as paths (its parts name
/// them), each once.
pub fn of_user(user: &UserMessage) -> Vec<Picture> {
    let mut pictures = Vec::new();
    let mut own = Vec::new();
    for (n, file) in user.files.iter().enumerate() {
        let part = part_of(file);
        if let Some(path) = part.uri.and_then(|uri| uri.strip_prefix("file://")) {
            own.push(percent_decoded(path));
        }
        if !part.is_picture {
            continue;
        }
        let source = if embedded(file).is_some() || part.uri.is_some_and(|uri| uri.starts_with("data:")) {
            Source::Inline(Arc::new(Inline::Attached { files: user.files.clone(), index: n }))
        } else if let Some(uri) = part.uri.filter(|uri| uri.starts_with("file://")) {
            Source::File(uri.to_owned())
        } else {
            continue;
        };
        pictures.push(Picture { id: format!("{}#{n}", user.id), source, name: part.name, caption: None });
    }
    let mut seen: Vec<String> = Vec::new();
    for path in user.parts().paths {
        if !is_picture_path(&path) || own.contains(&path) || seen.contains(&path) {
            continue;
        }
        seen.push(path.clone());
        pictures.push(Picture { id: format!("{}@{path}", user.id), name: path.rsplit('/').next().map(str::to_owned), source: Source::File(file_uri(&path)), caption: None });
    }
    pictures
}

/// Whether a step brings a picture to show you in the conversation's flow.
pub fn is_made(name: &str, state: &Value) -> bool {
    name == "generate_image" || crate::own_tools::is(name, "show_file") || (crate::own_tools::is(name, "browser_screenshot") && state.pointer("/input/show") == Some(&Value::Bool(true)))
}

/// The pictures a finished step `step` (tool `name`, its `state`) brought to show you: the file it
/// showed, if it's a picture; the images it made, or the screenshot it took to show you. None for
/// any other step, nor one at work or failed.
pub fn of_step(step: &str, name: &str, state: &Value) -> Vec<Picture> {
    if !is_made(name, state) || state.get("status").and_then(Value::as_str) != Some("completed") {
        return Vec::new();
    }
    if crate::own_tools::is(name, "show_file") {
        return shown_files::of_tool(step, name, state)
            .filter(|file| file.kind == FileKind::Picture)
            .map(|file| Picture { id: file.id, source: Source::File(file.uri), name: Some(file.name), caption: file.caption })
            .into_iter()
            .collect();
    }
    let caption = state.pointer("/input/caption").and_then(Value::as_str).filter(|caption| !caption.is_empty()).map(str::to_owned);
    outputs(step, state, caption)
}

/// A picture written in a reply's words (`![alt](url)`), as `id`: one in it (`data:`), or a file on
/// the conversation's computer (`file://`, or a full path). None for any other (a web address,
/// a path from nowhere), which isn't read.
pub fn of_address(id: String, url: &str, alt: &str) -> Option<Picture> {
    let source = if url.starts_with("data:image/") {
        Source::Inline(Arc::new(Inline::Address(url.to_owned())))
    } else if url.starts_with("file:///") {
        Source::File(url.to_owned())
    } else if url.starts_with('/') {
        Source::File(file_uri(url))
    } else {
        return None;
    };
    let name = if alt.is_empty() { url.rsplit('/').next().filter(|_| !url.starts_with("data:")).map(str::to_owned) } else { Some(alt.to_owned()) };
    Some(Picture { id, source, name, caption: None })
}

/// The pictures a step brought back for itself (a page's screenshot it took, a picture it opened),
/// shown inside the step once it's opened: any finished step's but one that shows its pictures in
/// the flow (`of_step`).
pub fn of_step_own(step: &str, name: &str, state: &Value) -> Vec<Picture> {
    if is_made(name, state) || !matches!(state.get("status").and_then(Value::as_str), Some("completed" | "failed" | "error")) {
        return Vec::new();
    }
    outputs(step, state, None)
}

/// Whether a step brought back pictures for itself (`of_step_own`), without reading them.
pub fn has_own(name: &str, state: &Value) -> bool {
    !is_made(name, state)
        && matches!(state.get("status").and_then(Value::as_str), Some("completed" | "failed" | "error"))
        && state.get("content").or_else(|| state.get("attachments")).and_then(Value::as_array).is_some_and(|parts| {
            parts.iter().any(|part| part.get("mime").and_then(Value::as_str).is_some_and(|mime| mime.to_ascii_lowercase().starts_with("image/")))
        })
}

fn outputs(step: &str, state: &Value, caption: Option<String>) -> Vec<Picture> {
    let Some(parts) = state.get("content").or_else(|| state.get("attachments")).and_then(Value::as_array) else { return Vec::new() };
    parts
        .iter()
        .enumerate()
        .filter_map(|(n, part)| {
            let mime = text(part, "mime").unwrap_or_default().to_ascii_lowercase();
            let uri = text(part, "uri").or_else(|| text(part, "url"))?;
            if !mime.starts_with("image/") {
                return None;
            }
            let source = if uri.starts_with("data:") { Source::Inline(Arc::new(Inline::Address(uri))) } else if uri.starts_with("file://") { Source::File(uri) } else { return None };
            Some(Picture { id: format!("{step}-{n}"), source, name: text(part, "name").or_else(|| text(part, "filename")), caption: caption.clone() })
        })
        .collect()
}

/// A `data:` address's bytes (or base64 alone).
pub fn inline_bytes(data: &str) -> Option<Vec<u8>> {
    let encoded = match data.strip_prefix("data:") {
        Some(rest) => {
            let (head, body) = rest.split_once(',')?;
            if !head.ends_with(";base64") {
                return Some(percent_decoded(body).into_bytes());
            }
            body
        }
        None => data,
    };
    base64::engine::general_purpose::STANDARD.decode(encoded.trim()).ok()
}

/// The path of a `file://` address as [`file_uri`] writes it; none for one on a network share.
pub fn path_of(uri: &str) -> Option<String> {
    let path = percent_decoded(uri.strip_prefix("file://")?);
    match path.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => Some(path[1..].to_owned()),
        [b'/', ..] => Some(path),
        _ => None,
    }
}

pub(crate) fn percent_decoded(path: &str) -> String {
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

/// The most of a picture a conversation reads.
pub const PICTURE_MOST: usize = shown_files::FILE_MOST;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(files: Value, text: &str) -> UserMessage {
        serde_json::from_value(json!({ "id": "msg_1", "time": { "created": 1.0 }, "text": text, "files": files })).unwrap()
    }

    #[test]
    fn a_files_address_leads_back_to_its_path() {
        for path in ["/Users/sam/shot 1.png", "/srv/kasım%.png", "C:/Users/sam/a.png"] {
            assert_eq!(path_of(&file_uri(path)).as_deref(), Some(path));
        }
        assert_eq!(path_of("file://nas/pictures/a.png"), None);
        assert_eq!(path_of("https://kuvo.run/a.png"), None);
    }

    #[test]
    fn a_messages_pictures_are_its_picture_files_then_the_pictures_it_sent_as_paths() {
        let message = user(
            json!([
                { "mime": "image/png", "name": "shot.png", "source": { "type": "uri", "uri": "file:///Users/sam/shot%201.png" } },
                { "mime": "text/plain", "name": "notes.txt", "source": { "type": "uri", "uri": "file:///Users/sam/notes.txt" } },
                { "mime": "image/jpeg", "data": "AAAA" },
            ]),
            "Look",
        );
        let pictures = of_user(&message);
        assert_eq!(pictures.iter().map(|picture| picture.id.as_str()).collect::<Vec<_>>(), ["msg_1#0", "msg_1#2"]);
        assert_eq!(pictures[0].source, Source::File("file:///Users/sam/shot%201.png".into()));
        let Source::Inline(data) = &pictures[1].source else { panic!("inline") };
        assert_eq!(data.encoded(), Some("AAAA"));
    }

    #[test]
    fn sent_picture_sources_share_the_messages_encoded_bytes() {
        let body = "AQID".repeat(65536);
        let message = user(json!([
            {"mime":"image/jpeg","data":body},
            {"mime":"image/png","url":format!("data:image/png;base64,{body}")}
        ]), "Look");
        let pictures = of_user(&message);
        for (n, field) in ["data", "url"].into_iter().enumerate() {
            let Source::Inline(data) = &pictures[n].source else { panic!("inline file") };
            let text = data.encoded().unwrap();
            let encoded = text.split_once(',').map_or(text, |(_, body)| body);
            let original = message.files[n][field].as_str().unwrap();
            let original = original.split_once(',').map_or(original, |(_, body)| body);
            assert_eq!(encoded.as_ptr(), original.as_ptr());
            assert_eq!(inline_bytes(text).unwrap().len(), 3 * 65536);
        }
    }

    #[test]
    fn a_step_shows_a_picture_only_once_its_done_and_only_one_it_shows_you() {
        let shown = json!({ "status": "completed", "input": { "path": "/home/sam/chart one.png", "caption": "The chart" }, "content": [] });
        let pictures = of_step("prt_1", "kuvo-browser_show_file", &shown);
        assert_eq!(pictures, [Picture { id: "prt_1-shown".into(), source: Source::File("file:///home/sam/chart%20one.png".into()), name: Some("chart one.png".into()), caption: Some("The chart".into()) }]);
        assert!(of_step("prt_1", "kuvo-browser_show_file", &json!({ "status": "completed", "input": { "path": "/home/sam/report.pdf" } })).is_empty());
        assert!(of_step("prt_1", "kuvo-browser_show_file", &json!({ "status": "running", "input": { "path": "/a.png" } })).is_empty());
        let own = json!({ "status": "completed", "input": {}, "content": [{ "type": "file", "uri": "data:image/png;base64,AAAA", "mime": "image/png" }] });
        assert!(of_step("prt_2", "kuvo-browser_browser_screenshot", &own).is_empty(), "taken for itself");
        let for_you = json!({ "status": "completed", "input": { "show": true }, "content": [{ "type": "text", "text": "ok" }, { "type": "file", "uri": "data:image/png;base64,AAAA", "mime": "image/png" }] });
        assert_eq!(of_step("prt_2", "kuvo-browser_browser_screenshot", &for_you)[0].id, "prt_2-1");
        // One taken for itself shows inside the step instead.
        assert_eq!(of_step_own("prt_2", "kuvo-browser_browser_screenshot", &own)[0].id, "prt_2-0");
        assert!(of_step_own("prt_2", "kuvo-browser_browser_screenshot", &for_you).is_empty());
    }

    #[test]
    fn inline_pictures_decode() {
        assert_eq!(inline_bytes("data:image/png;base64,AAEC"), Some(vec![0, 1, 2]));
        assert_eq!(inline_bytes("AAEC"), Some(vec![0, 1, 2]));
    }
}

#[cfg(test)]
mod file_address_tests {
    use super::*;

    #[test]
    fn a_file_address_uses_the_owners_path_style_not_the_clients() {
        assert_eq!(file_uri("/home/sam/my photo.png"), "file:///home/sam/my%20photo.png");
        assert_eq!(file_uri(r"C:\Users\sam\my photo.png"), "file:///C:/Users/sam/my%20photo.png");
        assert_eq!(file_uri("D:/notes/a#b.png"), "file:///D:/notes/a%23b.png");
        assert_eq!(file_uri(r"\\server\share\my photo.png"), "file://server/share/my%20photo.png");
    }
}
