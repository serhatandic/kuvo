//! What a composer's attachment tile shows of a file (`kuvo/file/info?preview=1`): its kind and
//! the words under its name, the first lines of its text, the first cells of a sheet, a PDF's
//! pages, the address of its picture, and the name the message's words call it by. The box says
//! all of it so every client draws the same tile.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::Serialize;

use super::opened::mime_of;
use super::{pdf, sheet};

/// The most of a file read for its first lines or a sheet's cells.
pub(crate) const READ_LIMIT: u64 = 64 * 1024;
/// The most of a file with no known extension looked at to tell whether it's text.
const SNIFF_LIMIT: u64 = 4 * 1024;
const LINES: usize = 8;
const LINE_CHARS: usize = 80;

pub(crate) use kuvo_store::file_kinds::{Kind, Kinded};
use kuvo_store::file_kinds::{by_name, kinded, other};

/// A file's kind by its name; for a name this doesn't know, by whether its first bytes are text.
pub(crate) fn kind_of(name: &str, file: &File) -> Kinded {
    if let Some(known) = by_name(name) {
        return known;
    }
    if mime_of(Path::new(name)).starts_with("text/") {
        return kinded(Kind::Text, "Text");
    }
    if mime_of(Path::new(name)) == "application/octet-stream" && starts_as_text(file) {
        return kinded(Kind::Text, "Text");
    }
    other(name)
}

/// Whether a file's first bytes are UTF-8 with no NUL (a character cut at the end is fine).
fn starts_as_text(file: &File) -> bool {
    read_start(file, SNIFF_LIMIT).is_some_and(|start| utf8_text(&start).is_some())
}

/// Bytes as text: none with a NUL in them or bytes that aren't UTF-8; a byte-order mark at the
/// start isn't part of it, and a character cut off at the end of what was read is left out.
pub(crate) fn utf8_text(bytes: &[u8]) -> Option<&str> {
    if bytes.contains(&0) {
        return None;
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()
        }
        Err(_) => None,
    }
}

/// The first lines of a text: each without its line break, tabs as four spaces, terminal
/// colours left out and other control characters as spaces, cut at 80 characters.
pub(crate) fn first_lines(text: &str) -> Vec<String> {
    text.split_inclusive('\n')
        .take(LINES)
        .map(|line| {
            let line = line.strip_suffix('\n').unwrap_or(line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            shown(line).chars().take(LINE_CHARS).collect()
        })
        .collect()
}

/// A line as a tile shows it.
fn shown(line: &str) -> String {
    let mut shown = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\t' => shown.push_str("    "),
            // An escape sequence (`ESC [ 31 m`): its parameters, then a final letter.
            '\u{1b}' if chars.peek() == Some(&'[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            c if c.is_control() => shown.push(' '),
            c => shown.push(c),
        }
        if shown.chars().count() > LINE_CHARS {
            break;
        }
    }
    shown
}

/// The first bytes of a file, at most `limit` of them, wherever an earlier read left it.
pub(crate) fn read_start(mut file: &File, limit: u64) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut start = Vec::new();
    file.take(limit).read_to_end(&mut start).ok()?;
    Some(start)
}

/// What a tile shows inside it.
#[derive(Debug, Default, Serialize)]
pub(crate) struct Preview {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) picture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) lines: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) language: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cells: Option<Vec<Vec<String>>>,
}

impl Preview {
    fn is_empty(&self) -> bool {
        self.picture.is_none()
            && self.lines.is_none()
            && self.language.is_none()
            && self.cells.is_none()
    }
}

/// A tile's preview of a file and, for a PDF, its pages. `picture` is the address of its
/// picture where the box can make one.
pub(crate) fn preview_of(
    name: &str,
    file: &File,
    kinded: &Kinded,
    picture: Option<String>,
) -> (Option<Preview>, Option<u64>) {
    let mut preview = Preview {
        picture,
        language: kinded.language,
        ..Preview::default()
    };
    let mut pages = None;
    match kinded.kind {
        Kind::Text | Kind::Code | Kind::Markdown => {
            preview.lines = read_start(file, READ_LIMIT)
                .as_deref()
                .and_then(utf8_text)
                .map(first_lines)
                .filter(|lines| !lines.is_empty());
        }
        Kind::Sheet => preview.cells = sheet::cells(name, file),
        Kind::Pdf => pages = pdf::pages(file),
        Kind::Picture | Kind::Archive | Kind::Other => {}
    }
    ((!preview.is_empty()).then_some(preview), pages)
}

/// The name an attachment goes by in a message's words: its own, or where another attachment
/// already took it, `stem (2).ext`, `(3)` and so on.
pub(crate) fn reference(name: &str, taken: &[&str]) -> String {
    if !taken.contains(&name) {
        return name.to_owned();
    }
    let (stem, extension) = match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => name.split_at(at),
        _ => (name, ""),
    };
    (2..)
        .map(|n| format!("{stem} ({n}){extension}"))
        .find(|candidate| !taken.contains(&candidate.as_str()))
        .expect("an unused number")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_gets_the_next_free_number() {
        assert_eq!(reference("a.png", &[]), "a.png");
        assert_eq!(reference("a.png", &["A.png"]), "a.png");
        assert_eq!(reference("a.png", &["a.png"]), "a (2).png");
        assert_eq!(reference("a.png", &["a.png", "a (2).png"]), "a (3).png");
        assert_eq!(reference("notes", &["notes"]), "notes (2)");
        assert_eq!(reference(".env", &[".env"]), ".env (2)");
        assert_eq!(reference("a.tar.gz", &["a.tar.gz"]), "a.tar (2).gz");
    }

    #[test]
    fn lines_drop_their_breaks_and_widen_tabs() {
        assert_eq!(first_lines("a\r\n\tb\n"), ["a", "    b"]);
        assert_eq!(first_lines("\u{1b}[1;31merror\u{1b}[0m: x\ry\u{7}"), ["error: x y "]);
        assert_eq!(first_lines(""), Vec::<String>::new());
        assert_eq!(first_lines(&"é".repeat(100))[0].chars().count(), 80);
        assert_eq!(utf8_text(b"ok \xC5"), Some("ok "));
        assert_eq!(utf8_text(b"\xFFok"), None);
    }
}
