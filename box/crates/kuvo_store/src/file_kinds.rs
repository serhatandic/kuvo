//! A file's kind by its name, as every tile says it (#5269): a composer's attachment
//! (`kuvo/file/info?preview=1`) and a message's files (`attachments`, #5557) alike.

use std::path::Path;

use serde::Serialize;

/// What a tile makes of a file. The four kinds after `Text` only reach a client that asked for a
/// preview: an older app reads `kind` as picture, pdf, text or other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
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
pub struct Kinded {
    pub kind: Kind,
    pub label: String,
    pub language: Option<&'static str>,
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

pub fn extension_of(name: &str) -> Option<String> {
    Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty())
        .map(str::to_lowercase)
}

pub fn kinded(kind: Kind, label: impl Into<String>) -> Kinded {
    Kinded {
        kind,
        label: label.into(),
        language: None,
    }
}

pub fn by_extension(extension: &str) -> Option<Kinded> {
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

/// A file's kind by its name alone (a known whole name, else its extension); none for a name this
/// doesn't know.
pub fn by_name(name: &str) -> Option<Kinded> {
    if let Some((_, language, label)) = CODE_NAMES.iter().find(|(known, ..)| *known == name) {
        return Some(Kinded {
            kind: Kind::Code,
            label: (*label).into(),
            language: Some(language),
        });
    }
    extension_of(name).as_deref().and_then(by_extension)
}

/// What a file is called by its extension where it's none this knows ("BLEND"), else "File".
pub fn other(name: &str) -> Kinded {
    let label = extension_of(name)
        .filter(|extension| (1..=5).contains(&extension.chars().count()))
        .map_or_else(|| "File".to_owned(), |extension| extension.to_uppercase());
    kinded(Kind::Other, label)
}

/// The kinds of picture every agent takes, by their first bytes.
pub fn picture_mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}
