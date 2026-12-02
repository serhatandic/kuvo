//! A composer's attachment as its tile draws it (#5269), as the box that has the file says it
//! (`kuvo/file/info?preview=1`, the `file.preview` feature): its kind and the words under its name,
//! a preview (a small picture by its address, a text's first lines, a sheet's first cells), and
//! the name it's written as in the message's words (`reference`), so every client and the agent
//! read the same names.

use std::path::Path;

use serde::Deserialize;

use crate::client::{BoxClient, decode};
use crate::error::{Error, Result};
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
