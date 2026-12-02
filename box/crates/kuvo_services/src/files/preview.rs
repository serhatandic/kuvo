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

/// What a tile makes of a file. The four kinds after `Text` only reach a client that asked for a
/// preview: an older app reads `kind` as picture, pdf, text or other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Picture,
    Pdf,
    Text,
    Code,
    Markdown,
    Sheet,
    Archive,
    Other,
}

/// A file's kind, the words under its name, and for code its language's id.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Kinded {
    pub(crate) kind: Kind,
    pub(crate) label: String,
    pub(crate) language: Option<&'static str>,
}

const PICTURES: &[(&str, &str)] = &[
    ("png", "PNG"),
    ("jpg", "JPEG"),
    ("jpeg", "JPEG"),
    ("gif", "GIF"),
    ("webp", "WebP"),
    ("heic", "HEIC"),
    ("heif", "HEIF"),
    ("bmp", "BMP"),
    ("tif", "TIFF"),
    ("tiff", "TIFF"),
    ("ico", "ICO"),
    ("svg", "SVG"),
];
const SHEETS: &[&str] = &["csv", "tsv", "xlsx", "xls", "numbers", "ods"];
const MARKDOWN: &[&str] = &["md", "markdown", "mdx"];
const ARCHIVES: &[&str] = &[
    "zip", "dmg", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "iso", "pkg",
];
const TEXT: &[&str] = &["txt", "text", "log"];

/// Each code extension: the language's id and its name.
const CODE: &[(&str, &str, &str)] = &[
    ("rs", "rust", "Rust"),
    ("ts", "typescript", "TypeScript"),
    ("tsx", "typescript", "TypeScript"),
    ("mts", "typescript", "TypeScript"),
    ("cts", "typescript", "TypeScript"),
    ("js", "javascript", "JavaScript"),
    ("jsx", "javascript", "JavaScript"),
    ("mjs", "javascript", "JavaScript"),
    ("cjs", "javascript", "JavaScript"),
    ("py", "python", "Python"),
    ("pyi", "python", "Python"),
    ("rb", "ruby", "Ruby"),
    ("go", "go", "Go"),
    ("swift", "swift", "Swift"),
    ("kt", "kotlin", "Kotlin"),
    ("kts", "kotlin", "Kotlin"),
    ("java", "java", "Java"),
    ("scala", "scala", "Scala"),
    ("groovy", "groovy", "Groovy"),
    ("gradle", "groovy", "Gradle"),
    ("c", "c", "C"),
    ("h", "c", "C"),
    ("cpp", "cpp", "C++"),
    ("cc", "cpp", "C++"),
    ("cxx", "cpp", "C++"),
    ("hpp", "cpp", "C++"),
    ("hh", "cpp", "C++"),
    ("hxx", "cpp", "C++"),
    ("m", "objective-c", "Objective-C"),
    ("mm", "objective-cpp", "Objective-C++"),
    ("cs", "csharp", "C#"),
    ("fs", "fsharp", "F#"),
    ("php", "php", "PHP"),
    ("pl", "perl", "Perl"),
    ("pm", "perl", "Perl"),
    ("lua", "lua", "Lua"),
    ("r", "r", "R"),
    ("jl", "julia", "Julia"),
    ("dart", "dart", "Dart"),
    ("ex", "elixir", "Elixir"),
    ("exs", "elixir", "Elixir"),
    ("erl", "erlang", "Erlang"),
    ("hs", "haskell", "Haskell"),
    ("ml", "ocaml", "OCaml"),
    ("clj", "clojure", "Clojure"),
    ("zig", "zig", "Zig"),
    ("nim", "nim", "Nim"),
    ("nix", "nix", "Nix"),
    ("sh", "shell", "Shell"),
    ("bash", "shell", "Shell"),
    ("zsh", "shell", "Shell"),
    ("fish", "fish", "Fish"),
    ("ps1", "powershell", "PowerShell"),
    ("bat", "batch", "Batch"),
    ("cmd", "batch", "Batch"),
    ("sql", "sql", "SQL"),
    ("html", "html", "HTML"),
    ("htm", "html", "HTML"),
    ("css", "css", "CSS"),
    ("scss", "scss", "SCSS"),
    ("sass", "sass", "Sass"),
    ("less", "less", "Less"),
    ("vue", "vue", "Vue"),
    ("svelte", "svelte", "Svelte"),
    ("astro", "astro", "Astro"),
    ("json", "json", "JSON"),
    ("jsonc", "json", "JSON"),
    ("json5", "json", "JSON"),
    ("yaml", "yaml", "YAML"),
    ("yml", "yaml", "YAML"),
    ("toml", "toml", "TOML"),
    ("xml", "xml", "XML"),
    ("plist", "xml", "XML"),
    ("ini", "ini", "INI"),
    ("graphql", "graphql", "GraphQL"),
    ("gql", "graphql", "GraphQL"),
    ("proto", "protobuf", "Protobuf"),
    ("tf", "hcl", "Terraform"),
    ("hcl", "hcl", "HCL"),
    ("tex", "latex", "LaTeX"),
    ("vim", "vim", "Vim script"),
];

/// Code known by its whole name rather than an extension.
const CODE_NAMES: &[(&str, &str, &str)] = &[
    ("Makefile", "makefile", "Makefile"),
    ("GNUmakefile", "makefile", "Makefile"),
    ("Dockerfile", "dockerfile", "Dockerfile"),
    ("Containerfile", "dockerfile", "Dockerfile"),
    ("CMakeLists.txt", "cmake", "CMake"),
];

fn extension_of(name: &str) -> Option<String> {
    Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty())
        .map(str::to_lowercase)
}

fn kinded(kind: Kind, label: impl Into<String>) -> Kinded {
    Kinded {
        kind,
        label: label.into(),
        language: None,
    }
}

/// A file's kind by its name; for a name this doesn't know, by whether its first bytes are text.
pub(crate) fn kind_of(name: &str, file: &File) -> Kinded {
    if let Some((_, language, label)) = CODE_NAMES.iter().find(|(known, ..)| *known == name) {
        return Kinded {
            kind: Kind::Code,
            label: (*label).into(),
            language: Some(language),
        };
    }
    let extension = extension_of(name);
    let known = extension.as_deref().and_then(by_extension);
    if let Some(known) = known {
        return known;
    }
    if mime_of(Path::new(name)).starts_with("text/") {
        return kinded(Kind::Text, "Text");
    }
    if mime_of(Path::new(name)) == "application/octet-stream" && starts_as_text(file) {
        return kinded(Kind::Text, "Text");
    }
    let label = extension
        .filter(|extension| (1..=5).contains(&extension.chars().count()))
        .map_or_else(|| "File".to_owned(), |extension| extension.to_uppercase());
    kinded(Kind::Other, label)
}

fn by_extension(extension: &str) -> Option<Kinded> {
    if let Some((_, label)) = PICTURES.iter().find(|(known, _)| *known == extension) {
        return Some(kinded(Kind::Picture, *label));
    }
    if extension == "pdf" {
        return Some(kinded(Kind::Pdf, "PDF"));
    }
    if SHEETS.contains(&extension) {
        return Some(kinded(Kind::Sheet, "Sheet"));
    }
    if MARKDOWN.contains(&extension) {
        return Some(kinded(Kind::Markdown, "Markdown"));
    }
    if ARCHIVES.contains(&extension) {
        return Some(kinded(Kind::Archive, extension.to_uppercase()));
    }
    if let Some((_, language, label)) = CODE.iter().find(|(known, ..)| *known == extension) {
        return Some(Kinded {
            kind: Kind::Code,
            label: (*label).into(),
            language: Some(language),
        });
    }
    if TEXT.contains(&extension) {
        return Some(kinded(Kind::Text, if extension == "log" { "Log" } else { "Text" }));
    }
    None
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
