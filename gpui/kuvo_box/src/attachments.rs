//! A composer's attachment as its tile draws it (#5269), as the box that has the file says it
//! (`kuvo/file/info?preview=1`, the `file.preview` feature): its kind and the words under its name,
//! a preview (a small picture by its address, a text's first lines, a sheet's first cells), and
//! the name it's written as in the message's words (`reference`), so every client and the agent
//! read the same names.

use std::ops::Range;
use std::path::Path;

use serde::Deserialize;

use crate::client::{BoxClient, decode};
use crate::error::{Error, Result};
use crate::messages::UserMessage;
use crate::parts::{Parts, Pasted};
use crate::paths;
use crate::transport::Request;

/// A box that says previews (`kuvo/file/info?preview=1`, `kuvo/file/preview`).
pub const PREVIEW_FEATURE: &str = "file.preview";

/// What an attachment is, for its preview's look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TileKind {
    Picture,
    Pdf,
    Text,
    Code,
    Markdown,
    Sheet,
    Archive,
    #[default]
    #[serde(other)]
    Other,
}

/// What's drawn in a tile's preview, as its box made it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct Preview {
    /// A small picture's address on that box (`kuvo/file/preview?…`).
    #[serde(default)]
    pub picture: Option<String>,
    /// A text's first lines.
    #[serde(default)]
    pub lines: Option<Vec<String>>,
    /// Code's language, by its id ("rust").
    #[serde(default)]
    pub language: Option<String>,
    /// A sheet's first rows of cells.
    #[serde(default)]
    pub cells: Option<Vec<Vec<String>>>,
}

/// An attachment as its box says it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Tile {
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub kind: TileKind,
    /// The words under its name ("PNG", "Rust", "Log").
    #[serde(default)]
    pub kind_label: Option<String>,
    /// A PDF's pages.
    #[serde(default)]
    pub pages: Option<u64>,
    #[serde(default)]
    pub preview: Preview,
    /// The name it's written as in the words.
    #[serde(default)]
    pub reference: Option<String>,
}

#[derive(Deserialize)]
struct Reply {
    exists: bool,
    #[serde(flatten)]
    tile: Option<Tile>,
}

impl Tile {
    /// "PNG · 412 KB", "PDF · 3 pages": the words under its name.
    pub fn detail(&self) -> String {
        let amount = match self.pages {
            Some(1) => "1 page".to_owned(),
            Some(pages) => format!("{pages} pages"),
            None => size_words(self.size),
        };
        match self.kind_label.as_deref().filter(|label| !label.is_empty()) {
            Some(label) => format!("{label} · {amount}"),
            None => amount,
        }
    }
}

/// A size as a tile says it: "412 KB", "2.3 MB".
pub fn size_words(bytes: u64) -> String {
    const KB: f64 = 1024.;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{} KB", (b / KB).round().max(1.))
    } else if b < KB * KB * KB {
        let mb = b / KB / KB;
        if mb < 10. { format!("{:.1} MB", mb) } else { format!("{} MB", mb.round()) }
    } else {
        format!("{:.1} GB", b / KB / KB / KB)
    }
}

impl BoxClient {
    /// `path` on this box's computer, as its tile draws it: named past `taken` (the names already
    /// written in the message). `Error::NotFound` when it isn't there.
    pub fn attachment_tile(&self, path: &Path, taken: &[String]) -> Result<Tile> {
        let uri = crate::parts::File::at(path).uri;
        let mut route = format!("kuvo/file/info?uri={}&preview=1", paths::query_value(&uri));
        for name in taken {
            route.push_str("&taken=");
            route.push_str(&paths::query_value(name));
        }
        let response = self.send(&Request::get(route))?;
        let reply: Reply = decode(&response)?;
        if !reply.exists {
            return Err(Error::NotFound);
        }
        reply.tile.ok_or_else(|| Error::BadAnswer("The box did not say the file.".into()))
    }

    /// A preview's picture, by the address its box gave (`Tile::preview.picture`): its bytes and
    /// their type.
    pub fn attachment_picture(&self, address: &str) -> Result<(Vec<u8>, Option<String>)> {
        if !address.starts_with("kuvo/file/preview?") {
            return Err(Error::BadAnswer("That isn’t a preview’s address.".into()));
        }
        let response = self.send(&Request::get(address.to_owned()))?;
        if !response.is_success() {
            return Err(Error::Refused(crate::error::Refusal::from_answer(response.status, &response.body)));
        }
        Ok((response.body, response.content_type))
    }
}

/// A file a message carries as its box says it (`attachments`, #5557): its box decides which
/// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
/// `[name]` in the words is a file, and says its kind and size. A box from before says none.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Said {
    pub name: String,
    #[serde(default)]
    pub kind: TileKind,
    #[serde(default)]
    pub kind_label: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
    /// Which of the message's `files` it is.
    #[serde(default)]
    pub file: Option<usize>,
    /// Its full path on the message's computer.
    #[serde(default)]
    pub path: Option<String>,
    /// The address its box opens it by (#5597): where its box keeps it on disk. `Some(None)` where
    /// its box keeps none (one carried in the message: its `file` holds its bytes); `None` from a
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// box before, which doesn't say.
    #[serde(default, deserialize_with = "said_or_none")]
    pub uri: Option<Option<String>>,
    /// Where its `[name]` stands in the message's words (UTF-8 bytes, brackets included).
    #[serde(default)]
    pub written: Option<Pasted>,
}

/// A field that's said, as it's said (null too): one not said is the field's `default`.
fn said_or_none<'de, D: serde::Deserializer<'de>>(said: D) -> std::result::Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(said).map(Some)
}

impl Said {
    /// What a tile says of it before (or without) its box saying more.
    pub fn tile(&self) -> Option<Tile> {
        let size = self.size?;
        Some(Tile { name: self.name.clone(), size, kind: self.kind, kind_label: self.kind_label.clone(), ..Tile::default() })
    }
}

/// A file a sent message carries, to draw as the tile the composer drew it as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    /// Its name, as a tile says it: never where its box keeps it.
    pub name: String,
    pub how: How,
    /// What its message's box said of it (its kind and size), until its own box says more.
    pub said: Option<Tile>,
    /// The address its box opens it by, where its box said one (`Said::uri`, #5608).
    pub uri: Option<String>,
}

impl Carried {
    pub fn new(name: String, how: How) -> Carried {
        Carried { name, how, said: None, uri: None }
    }

    /// The same file: by where it is, else (one known by its name alone) by its name too.
    fn same(&self, other: &Carried) -> bool {
        match (&self.how, &other.how) {
            (How::Bare { .. }, How::Bare { .. }) => self.name == other.name && self.how == other.how,
            (how, other) => how == other,
        }
    }
}

/// Where a carried file is, so a tile can say more of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    /// A picture, by its id among the conversation's pictures (`pictures::of_user`).
    Picture(String),
    /// A file on its box's disk, by its full path: its box can say what it is and show it.
    Path(String),
    /// A file on this computer, by its full path, sent from here (still on its way, or its box's
    /// copy came without it): what the composer's box said of it, opened here.
    Here(String),
    /// Nothing but its name (and its size, where it came in the message).
    Bare { size: Option<u64> },
}

/// What a sent message of yours shows: its words as written, with the name the composer wrote in
/// them for each file (`[crash.log]`) where it stands, beside what it was said about; and its
/// files, in the order they were attached (as their names stand in the words).
pub struct Sent {
    pub parts: Parts,
    pub carried: Vec<Carried>,
    /// Where each file's `[name]` stands in `parts.words` (brackets included), in order. A `[name]`
    /// that's no file's ("[Image 3]", "[todo]") isn't among them.
    pub names: Vec<Range<usize>>,
}

impl Sent {
    /// Its words without its files' names: what's left to say once its tiles say the files.
    pub fn words_alone(&self) -> Parts {
        cut_names(self.parts.clone(), self.names.clone())
    }

    /// The names its words write for its files, each as written ("notes (2).md"), once each.
    pub fn written(&self) -> Vec<String> {
        let mut written: Vec<String> = Vec::new();
        for range in &self.names {
            let name = self.parts.words[range.start + 1..range.end - 1].to_owned();
            if !written.contains(&name) {
                written.push(name);
            }
        }
        written
    }

    /// Whether it says nothing but its files: no words beside their names.
    pub fn only_files(&self) -> bool {
        !self.carried.is_empty() && self.words_alone().words.trim().is_empty()
    }
}

/// Where each of `names` (as written, without brackets) stands as `[name]` in `text`, in order,
/// brackets included: how sent words draw their files' names as the composer drew them.
pub fn names_in(text: &str, names: &[String]) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    for name in names {
        let written = format!("[{name}]");
        found.extend(text.match_indices(&written).map(|(at, _)| at..at + written.len()));
    }
    found.sort_by_key(|range| (range.start, std::cmp::Reverse(range.end)));
    let mut kept: Vec<Range<usize>> = Vec::with_capacity(found.len());
    for range in found {
        if kept.last().is_none_or(|last| last.end <= range.start) {
            kept.push(range);
        }
    }
    kept
}

/// The files `user` carried: those in the message, then those it sent as paths (its parts name
/// them), each once, ordered as their names stand in its words.
pub fn of_message(user: &UserMessage) -> Sent {
    of_message_with(user, Vec::new())
}

/// [`of_message`], with `more` it carried as well (what was sent from here, where its box's copy
/// came without it), each that isn't among its own.
pub fn of_message_with(user: &UserMessage, more: Vec<Carried>) -> Sent {
    let parts = user.parts();
    if let Some(said) = &user.attachments {
        return of_said(user, parts, said, more);
    }
    // COMPAT(2027-03-11): a box before #5557 doesn't say a message's files: which `[name]` is one is
    // told here, as before. The app's stand-in plays that box (it says no `attachments`); goes
    // once it says them.
    let mut carried = Vec::new();
    let mut own = Vec::new();
    for (n, file) in user.files.iter().enumerate() {
        let part = crate::pictures::part_of(file);
        let path = part.uri.and_then(|uri| uri.strip_prefix("file://")).map(crate::pictures::percent_decoded);
        // (A name that's a path, as an engine may give one, is named by its file.)
        let name = part.name.as_deref().map(|name| name.trim_end_matches('/').rsplit(['/', '\\']).next().unwrap_or(name).to_owned()).filter(|name| !name.is_empty()).or_else(|| path.as_deref().and_then(|path| path.rsplit('/').next()).map(str::to_owned)).unwrap_or_else(|| "Attachment".into());
        if part.is_picture {
            if part.uri.is_some() || file.get("data").is_some() {
                carried.push(Carried::new(name, How::Picture(format!("{}#{n}", user.id))));
            }
        } else if let Some(path) = &path {
            carried.push(Carried::new(name, How::Path(path.clone())));
        } else {
            let size = part.uri.and_then(|uri| uri.split_once(',')).map(|(_, data)| data.trim_end_matches('=').len() as u64 * 3 / 4);
            carried.push(Carried::new(name, How::Bare { size }));
        }
        own.extend(path);
    }
    let mut seen: Vec<&str> = Vec::new();
    for path in &parts.paths {
        if own.contains(path) || seen.contains(&path.as_str()) {
            continue;
        }
        seen.push(path);
        // (Never the folder its box keeps it in: that's where it is, not what it's called.)
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_owned();
        let how = if crate::pictures::is_picture_path(path) { How::Picture(format!("{}@{path}", user.id)) } else { How::Path(path.clone()) };
        carried.push(Carried::new(name, how));
    }
    for each in more {
        if !carried.iter().any(|known| known.same(&each)) {
            carried.push(each);
        }
    }
    named(parts, carried)
}

/// What a message's box said it carries (`attachments`), each where it is, and where the `[name]`
/// its box placed for each stands. `more` that its box didn't say (sent from here, its copy came
/// without them) go after, their names found as before.
fn of_said(user: &UserMessage, parts: Parts, said: &[Said], more: Vec<Carried>) -> Sent {
    let mut carried: Vec<Carried> = said.iter().map(|each| carried_of(&user.id, each)).collect();
    let words = parts.words.as_str();
    // (A place that isn't its `[name]` in these words, as words read apart from the box's, isn't one.)
    let mut names: Vec<Range<usize>> = said
        .iter()
        .filter_map(|each| Some((each.written?.range(), &each.name)))
        .filter(|(range, name)| {
            words.get(range.clone()).and_then(|written| written.strip_prefix('[')?.strip_suffix(']')).is_some_and(|written| is_reference(written, name))
        })
        .map(|(range, _)| range)
        .collect();
    names.sort_by_key(|range| range.start);
    names.dedup();
    let more: Vec<Carried> = more.into_iter().filter(|each| !carried.iter().any(|known| known.same(each))).collect();
    let (found, more) = place_names(&parts, more, &names);
    names.extend(found);
    names.sort_by_key(|range| range.start);
    carried.extend(more);
    Sent { parts, carried, names }
}

/// A file its box said, as a tile draws it: a picture among the conversation's pictures
/// (`pictures::of_user`), one on its box's disk by its path, else by what its box said alone.
pub fn carried_of(id: &str, said: &Said) -> Carried {
    let how = match (said.kind == TileKind::Picture, said.file, &said.path) {
        (true, Some(n), _) => How::Picture(format!("{id}#{n}")),
        (true, None, Some(path)) => How::Picture(format!("{id}@{path}")),
        (false, _, Some(path)) => How::Path(path.clone()),
        _ => How::Bare { size: said.size },
    };
    Carried { name: said.name.clone(), how, said: said.tile(), uri: said.uri.clone().flatten() }
}

/// A sent file's tile, opened as a file its agent showed is: by `uri`, the address its box gave it,
/// and by its `path` on its box's computer where the app is on that computer. With none, by its
/// path's address, as before: one its box keeps nowhere (sent by its path, it's where it was), or
/// COMPAT(2027-03-11): a box before #5597, which says none.
pub fn sent_file(path: &str, uri: Option<&str>) -> crate::shown_files::ShownFile {
    crate::shown_files::ShownFile {
        id: format!("sent:{path}"),
        uri: uri.map_or_else(|| crate::pictures::file_uri(path), str::to_owned),
        path: path.to_owned(),
        name: path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_owned(),
        caption: None,
        kind: crate::shown_files::FileKind::Other,
        computer: None,
        session: None,
    }
}

/// `parts` as written, with where the `[name]` written for each of `carried` stands, and `carried`
/// ordered as their names stand. A name stands once for each file; a second "notes.md" is
/// "[notes (2).md]". What was pasted is never a name.
pub fn named(parts: Parts, carried: Vec<Carried>) -> Sent {
    let (names, carried) = place_names(&parts, carried, &[]);
    Sent { parts, carried, names }
}

/// Where the `[name]` written for each of `carried` stands in `parts`' words (none in what was
/// pasted, nor at a place already `taken`), in order, and `carried` ordered as their names stand.
fn place_names(parts: &Parts, carried: Vec<Carried>, taken: &[Range<usize>]) -> (Vec<Range<usize>>, Vec<Carried>) {
    let words = parts.words.as_str();
    let pasted = |at: usize| parts.pasted.iter().any(|each| each.start <= at && at < each.end);
    let mut tokens: Vec<(std::ops::Range<usize>, &str)> = Vec::new();
    for (start, _) in words.match_indices('[') {
        let Some(end) = words[start + 1..].find([']', '[', '\n']).filter(|end| words.as_bytes()[start + 1 + end] == b']') else { continue };
        if !pasted(start) && !taken.iter().any(|range| range.start <= start && start < range.end) {
            tokens.push((start..start + end + 2, &words[start + 1..start + 1 + end]));
        }
    }
    let mut taken = vec![false; tokens.len()];
    // (Its own name first, for every file; then a numbered one: a file called "notes (2).md" keeps
    // its own name from a second "notes.md".)
    let mut at: Vec<Option<usize>> = vec![None; carried.len()];
    for exact in [true, false] {
        for (n, each) in carried.iter().enumerate() {
            if at[n].is_some() {
                continue;
            }
            let matches = |token: &str| if exact { token == each.name } else { is_reference(token, &each.name) };
            if let Some(t) = tokens.iter().enumerate().position(|(t, (_, token))| !taken[t] && matches(token)) {
                taken[t] = true;
                at[n] = Some(t);
            }
        }
    }
    let mut found: Vec<(Option<std::ops::Range<usize>>, Carried)> = carried.into_iter().zip(at).map(|(each, at)| (at.map(|t| tokens[t].0.clone()), each)).collect();
    let mut names: Vec<std::ops::Range<usize>> = found.iter().filter_map(|(range, _)| range.clone()).collect();
    names.sort_by_key(|range| range.start);
    found.sort_by_key(|(range, _)| range.as_ref().map_or(usize::MAX, |range| range.start));
    (names, found.into_iter().map(|(_, each)| each).collect())
}

/// `parts`' words without each of `cut` (a `[name]`, each with one space beside it: the one after,
/// else the one before), what was pasted kept in its place.
fn cut_names(mut parts: Parts, mut cut: Vec<Range<usize>>) -> Parts {
    let words = parts.words.as_str();
    let pasted = |at: usize| parts.pasted.iter().any(|each| each.start <= at && at < each.end);
    cut.sort_by_key(|range| range.start);
    cut.dedup();
    // Each name goes with one space beside it: the one after, else the one before.
    let spaced: Vec<std::ops::Range<usize>> = cut
        .iter()
        .map(|range| {
            let space = |at: usize| words.as_bytes().get(at) == Some(&b' ') && !pasted(at);
            if space(range.end) {
                range.start..range.end + 1
            } else if range.start > 0 && space(range.start - 1) {
                range.start - 1..range.end
            } else {
                range.clone()
            }
        })
        .collect();
    let mut without = String::with_capacity(words.len());
    let mut from = 0;
    let mut gone = 0;
    let mut moved: Vec<(usize, usize)> = Vec::new();
    for range in &spaced {
        // (The space before one may be the one after the last.)
        let start = range.start.max(from);
        without.push_str(&words[from..start]);
        gone += range.end.max(start) - start;
        moved.push((range.end, gone));
        from = range.end.max(from);
    }
    without.push_str(&words[from..]);
    let shift = |at: usize| at - moved.iter().take_while(|(end, _)| *end <= at).last().map_or(0, |(_, gone)| *gone);
    for each in &mut parts.pasted {
        *each = Pasted { start: shift(each.start), end: shift(each.end) };
    }
    parts.words = without;
    parts
}

/// Whether `token` is how the composer writes `name` in the words: as it is, or numbered ("notes
/// (2).md") where it's a second of that name.
fn is_reference(token: &str, name: &str) -> bool {
    if token == name {
        return true;
    }
    let (stem, extension) = match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => (&name[..at], &name[at..]),
        _ => (name, ""),
    };
    token
        .strip_prefix(stem)
        .and_then(|rest| rest.strip_suffix(extension))
        .and_then(|rest| rest.strip_prefix(" (")?.strip_suffix(')'))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) && number.parse::<u32>().is_ok_and(|number| number >= 2))
}

/// The name a file is written as until its box says (at once as it's attached), and where a box
/// before `file.preview` can't: its own, "(2)", "(3)" … where it's among `taken`, as a box names
/// it (`reference`).
pub fn reference_without_box(name: &str, taken: &[String]) -> String {
    if !taken.iter().any(|each| each == name) {
        return name.to_owned();
    }
    let (stem, extension) = match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => (&name[..at], &name[at..]),
        _ => (name, ""),
    };
    (2..).map(|n| format!("{stem} ({n}){extension}")).find(|candidate| !taken.contains(candidate)).unwrap_or_else(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tile_reads_what_its_box_says_and_what_it_doesnt_know_draws_as_other() {
        let reply: Reply = serde_json::from_value(serde_json::json!({
            "exists": true, "name": "crash.log", "size": 49152, "kind": "text", "mime": "text/plain", "kindLabel": "Log",
            "preview": { "lines": ["15:02 INFO started"] }, "reference": "crash.log"
        })).unwrap();
        let tile = reply.tile.unwrap();
        assert_eq!((tile.kind, tile.detail(), tile.reference.as_deref()), (TileKind::Text, "Log · 48 KB".to_owned(), Some("crash.log")));
        let later: Reply = serde_json::from_value(serde_json::json!({ "exists": true, "name": "a.blend", "size": 3, "kind": "model3d", "mime": "x" })).unwrap();
        assert_eq!(later.tile.unwrap().kind, TileKind::Other);
        let pdf: Tile = serde_json::from_value(serde_json::json!({ "name": "a.pdf", "size": 1, "kind": "pdf", "kindLabel": "PDF", "pages": 3 })).unwrap();
        assert_eq!(pdf.detail(), "PDF · 3 pages");
    }

    fn user(files: serde_json::Value, words: &str, paths: serde_json::Value) -> UserMessage {
        serde_json::from_value(serde_json::json!({
            "id": "msg_1", "time": { "created": 1.0 }, "text": words, "files": files,
            "metadata": { "kuvo": { "parts": { "words": words, "paths": paths } } }
        }))
        .unwrap()
    }

    #[test]
    fn a_file_kept_in_a_folder_is_named_by_its_file_alone_and_its_name_in_the_words_goes() {
        let sent = of_message(&user(serde_json::json!([]), "[kasım.pdf] read this", serde_json::json!(["/box/attachments/ses_a/dd13b45d/kasım.pdf"])));
        assert_eq!(sent.carried, [Carried::new("kasım.pdf".into(), How::Path("/box/attachments/ses_a/dd13b45d/kasım.pdf".into()))]);
        assert_eq!(sent.words_alone().words, "read this");
    }

    #[test]
    fn files_are_in_the_order_their_names_stand_and_a_name_not_of_a_file_stays() {
        let picture = serde_json::json!({ "mime": "image/png", "name": "Pasted Image.png", "source": { "type": "uri", "uri": "data:image/png;base64,AQID" } });
        let sent = of_message(&user(serde_json::json!([picture]), "see [notes.md] and [Pasted Image.png], then [Image 3] and [notes (2).md]", serde_json::json!(["/b/x/notes.md", "/b/y/notes.md"])));
        let names: Vec<&str> = sent.carried.iter().map(|each| each.name.as_str()).collect();
        assert_eq!(names, ["notes.md", "Pasted Image.png", "notes.md"]);
        assert_eq!(sent.carried[1].how, How::Picture("msg_1#0".into()));
        // (A second "notes.md" is "[notes (2).md]": the first path goes with the first name.)
        assert_eq!(sent.words_alone().words, "see and, then [Image 3] and");
    }

    #[test]
    fn a_file_whose_own_name_is_numbered_keeps_it() {
        let carried = vec![Carried::new("notes.md".into(), How::Bare { size: None }), Carried::new("notes (2).md".into(), How::Bare { size: None })];
        let sent = named(Parts::words("[notes (2).md] [notes.md] ok"), carried);
        let (shown, ordered) = (sent.words_alone(), sent.carried);
        assert_eq!(shown.words, "ok");
        assert_eq!(ordered.iter().map(|each| each.name.as_str()).collect::<Vec<_>>(), ["notes (2).md", "notes.md"]);
    }

    #[test]
    fn what_was_pasted_keeps_its_words_and_its_place() {
        let mut parts = Parts::words("[a.log] check:\n[b.log]\nline");
        parts.pasted = vec![Pasted { start: 15, end: parts.words.len() }];
        let carried = vec![Carried::new("a.log".into(), How::Bare { size: None }), Carried::new("b.log".into(), How::Bare { size: None })];
        let sent = named(parts, carried);
        assert_eq!(sent.written(), ["a.log"], "a name in the paste is the paste's");
        let (shown, ordered) = (sent.words_alone(), sent.carried);
        // (The "[b.log]" inside the paste is part of it, not a file's name.)
        assert_eq!(shown.words, "check:\n[b.log]\nline");
        assert_eq!(&shown.words[shown.pasted[0].range()], "[b.log]\nline");
        assert_eq!(ordered.len(), 2);
    }

    fn said_by_box(files: serde_json::Value, words: &str, paths: serde_json::Value, attachments: serde_json::Value) -> UserMessage {
        let mut message = user(files, words, paths);
        message.attachments = serde_json::from_value(attachments).unwrap();
        message
    }

    #[test]
    fn a_box_that_says_a_messages_files_is_drawn_as_it_says_not_as_its_words_read() {
        // (Its words name two files and a "[name]" that's none; its box says which is which, a
        // second "notes.md" written "[notes (2).md]".)
        let words = "[notes (2).md] see [Pasted Image.png] and [Image 3] then [notes.md]";
        let picture = serde_json::json!({ "mime": "image/png", "name": "Pasted Image.png", "source": { "type": "uri", "uri": "data:image/png;base64,AQID" } });
        let sent = of_message(&said_by_box(
            serde_json::json!([picture]),
            words,
            serde_json::json!(["/b/x/notes.md", "/b/y/notes.md"]),
            serde_json::json!([
                { "name": "notes.md", "kind": "markdown", "kindLabel": "Markdown", "size": 2048, "path": "/b/y/notes.md", "written": { "start": 0, "end": 14 } },
                { "name": "Pasted Image.png", "kind": "picture", "kindLabel": "PNG", "size": 3, "file": 0, "written": { "start": 19, "end": 37 } },
                { "name": "notes.md", "kind": "markdown", "kindLabel": "Markdown", "path": "/b/x/notes.md", "written": { "start": 57, "end": 67 } },
            ]),
        ));
        let hows: Vec<&How> = sent.carried.iter().map(|each| &each.how).collect();
        assert_eq!(hows, [&How::Path("/b/y/notes.md".into()), &How::Picture("msg_1#0".into()), &How::Path("/b/x/notes.md".into())]);
        assert_eq!(sent.carried[0].said.as_ref().map(Tile::detail).as_deref(), Some("Markdown · 2 KB"));
        assert_eq!(sent.words_alone().words, "see and [Image 3] then");
        // (Its words stay as written, each file's name where it stands; "[Image 3]" is no file's.)
        assert_eq!(sent.parts.words, words);
        assert_eq!(sent.names, [0..14, 19..37, 57..67]);
        assert_eq!(sent.written(), ["notes (2).md", "Pasted Image.png", "notes.md"]);
        assert_eq!(names_in(words, &sent.written()), sent.names);
    }

    /// Nine pictures alike in name, each written before what's said about it: every name stays
    /// where it was written, in order, each the one its own file was attached as.
    #[test]
    fn names_alike_stay_beside_what_was_said_about_each() {
        let names: Vec<String> = (30..39).map(|n| format!("Pasted Image 2026-12-12 at 10.25.{n}.png")).collect();
        let mut words = String::new();
        let mut said = Vec::new();
        for (n, name) in names.iter().enumerate() {
            let start = words.len();
            words.push_str(&format!("[{name}] comment {n} [sic]\n"));
            said.push(serde_json::json!({ "name": name, "kind": "picture", "file": n, "written": { "start": start, "end": start + name.len() + 2 } }));
        }
        let files: Vec<serde_json::Value> = names.iter().map(|name| serde_json::json!({ "mime": "image/png", "name": name, "source": { "type": "uri", "uri": "data:image/png;base64,AQID" } })).collect();
        let sent = of_message(&said_by_box(serde_json::json!(files), &words, serde_json::json!([]), serde_json::json!(said)));
        assert_eq!(sent.parts.words, words, "as written");
        assert_eq!(sent.written(), names);
        for (n, range) in sent.names.iter().enumerate() {
            assert_eq!(&words[range.clone()], format!("[{}]", names[n]));
            assert!(words[range.end..].starts_with(&format!(" comment {n} [sic]")), "beside its own comment");
        }
        assert!(!sent.only_files());
    }

    #[test]
    fn a_box_that_says_a_message_carries_nothing_leaves_its_words_be() {
        // (The words read as a file's name to the app; its box says there's none.)
        let sent = of_message(&said_by_box(serde_json::json!([]), "[crash.log] is attached", serde_json::json!(["/b/crash.log"]), serde_json::json!([])));
        assert!(sent.carried.is_empty());
        assert_eq!(sent.words_alone().words, "[crash.log] is attached");
    }

    #[test]
    fn a_place_the_words_dont_have_is_left_be() {
        // (Words read apart from its box's: a place that isn't a "[name]" in them isn't cut.)
        let sent = of_message(&said_by_box(serde_json::json!([]), "hello [b.log] there", serde_json::json!([]), serde_json::json!([{ "name": "a.log", "kind": "text", "written": { "start": 6, "end": 13 } }, { "name": "b.log", "kind": "text", "written": { "start": 40, "end": 47 } }])));
        // (Not "[a.log]" where its box placed it, nor in the words at all.)
        assert_eq!(sent.words_alone().words, "hello [b.log] there");
        assert_eq!(sent.carried.len(), 2);
        assert_eq!(sent.carried[0].how, How::Bare { size: None });
    }

    #[test]
    fn a_box_before_attachments_is_read_as_before() {
        // (No `attachments`: which "[name]" is a file is told here.)
        let message = user(serde_json::json!([]), "[kasım.pdf] read this", serde_json::json!(["/box/attachments/ses_a/dd13b45d/kasım.pdf"]));
        assert!(message.attachments.is_none());
        let sent = of_message(&message);
        assert_eq!(sent.carried, [Carried::new("kasım.pdf".into(), How::Path("/box/attachments/ses_a/dd13b45d/kasım.pdf".into()))]);
        assert_eq!(sent.words_alone().words, "read this");
    }

    /// A sent file's tile, opened on the conversation's computer: by the address its box gave it
    /// (here not the one its path would make), else, from a box before or one it keeps nowhere, by
    /// its path's, as before.
    #[test]
    fn a_sent_files_tile_opens_by_the_address_its_box_gives_and_a_box_before_by_its_path() {
        let (path, kept) = ("/home/sam/.kuvo-code/attachments/ses_a/5f1c/report v2.pdf", "file:///srv/kept/ses_a/5f1c/report%20v2.pdf");
        assert_ne!(crate::pictures::file_uri(path), kept, "an address its path wouldn't make");
        let opens = |message: &UserMessage| {
            let sent = of_message(message);
            let [carried] = sent.carried.as_slice() else { panic!("one file: {:?}", sent.carried) };
            let How::Path(at) = &carried.how else { panic!("on its box's disk: {carried:?}") };
            let shown = sent_file(at, carried.uri.as_deref()).in_conversation("ses_a", Some("computer-b"));
            (shown.uri, shown.path, shown.computer, shown.session)
        };
        // (`uri` as its box says it: `None`, not said at all.)
        let said = |uri: Option<serde_json::Value>| {
            let mut file = serde_json::json!({ "name": "report v2.pdf", "kind": "pdf", "size": 3, "file": 0, "path": path, "written": { "start": 0, "end": 15 } });
            if let Some(uri) = uri {
                file["uri"] = uri;
            }
            said_by_box(serde_json::json!([{ "mime": "application/pdf", "name": "report v2.pdf", "source": { "type": "uri", "uri": kept } }]), "[report v2.pdf] read", serde_json::json!([]), serde_json::json!([file]))
        };
        let owner = |uri: &str| (uri.to_owned(), path.to_owned(), Some("computer-b".to_owned()), Some("ses_a".to_owned()));

        // Its box says where it's opened by: that, on the conversation's computer.
        assert_eq!(opens(&said(Some(serde_json::json!(kept)))), owner(kept));
        // One its box keeps nowhere (null): by its path, as before.
        assert_eq!(opens(&said(Some(serde_json::Value::Null))), owner(&crate::pictures::file_uri(path)));
        // A box before #5597 (no `uri`), and one before #5557 (no `attachments`): by its path.
        assert_eq!(opens(&said(None)), owner(&crate::pictures::file_uri(path)));
        assert_eq!(opens(&user(serde_json::json!([]), "[report v2.pdf] read", serde_json::json!([path]))), owner(&crate::pictures::file_uri(path)));
    }

    #[test]
    fn without_a_box_to_say_a_taken_name_gets_a_number() {
        let taken = vec!["notes.md".to_owned(), "notes (2).md".to_owned(), "Makefile".to_owned()];
        assert_eq!(reference_without_box("notes.md", &taken), "notes (3).md");
        assert_eq!(reference_without_box("Makefile", &taken), "Makefile (2)");
        assert_eq!(reference_without_box("a.png", &taken), "a.png");
        // (As the box names one ending in a dot.)
        assert_eq!(reference_without_box("notes.", &["notes.".to_owned()]), "notes. (2)");
    }
}
