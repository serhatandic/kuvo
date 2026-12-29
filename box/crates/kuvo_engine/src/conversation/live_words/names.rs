//! What a line may name: files, folders and hosts, only where they read as words and can't be a
//! password, a token or a key. What can't be named safely isn't named at all.

use std::sync::LazyLock;

use regex::Regex;
use crate::mask::sensitive;

/// The longest name shown.
const LONGEST: usize = 44;

/// A pattern of this module's own.
pub(super) fn pattern(of: &str) -> Regex {
    Regex::new(of).expect("a pattern of the live line's words")
}

/// Whether it reads as a name, and is safe to show.
pub(super) fn plain(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= LONGEST
        && name.chars().all(|c| c.is_alphanumeric() || "_@.+() -".contains(c))
        && !sensitive(name)
}

/// What a version is called before a file's path (`HEAD:src/a.rs`). (One letter is a Windows disk.)
static VERSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[\w.^~-]{2,}:(.*[./].*)$"));

/// A file's own name, and nothing of where it is: "pace.rs".
pub(super) fn file(path: &str) -> Option<String> {
    let path = VERSION.captures(path).and_then(|found| found.get(1)).map_or(path, |rest| rest.as_str());
    let name = path.rsplit(['/', '\\']).find(|part| !part.is_empty())?;
    (plain(name) && !matches!(name, "." | "..") && !name.starts_with('-')).then(|| name.to_owned())
}

static SCRIPT: LazyLock<Regex> = LazyLock::new(|| pattern(r"\w\.(sh|zsh|bash|command|[cm]?[jt]s|tsx|py|rb|pl|ps1|php|lua|swift)$"));

/// Whether a path ends as a script's does.
pub(super) fn is_script(path: &str) -> bool {
    SCRIPT.is_match(path)
}

static PACKAGE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(@[a-z][\w.-]*/)?[a-z][\w.-]*(@[\w.^~-]+)?$"));

pub(super) fn package(name: &str) -> bool {
    PACKAGE.is_match(name) && plain(&name.replace('/', "-"))
}

static WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"^([A-Z]{1,8}|[A-Z]?[a-z]{1,20}([A-Z][a-z]{2,20}|[A-Z]{2,4}){0,4})('s|’s|s)?$"));

/// A word as people write one, or several joined ("re-run", "docs:build").
pub(super) fn word(text: &str) -> bool {
    text.split(['-', ':']).all(|part| WORD.is_match(part))
}

/// Words and nothing else, so nothing in them can be a path, a value, an option or a secret.
pub(super) fn only_words(text: &str) -> bool {
    let words = |each: &str| {
        let each = each.trim_start_matches(['(', '“', '"', '‘']).trim_end_matches([')', '”', '"', ',', '.', '!', '?']);
        each == "–" || each == "—" || each.len() <= 3 && !each.is_empty() && each.chars().all(|c| c.is_ascii_digit()) || word(each)
    };
    !text.trim().is_empty() && text.split_whitespace().all(words)
}

static NAMED: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(#[0-9]{1,6}|[A-Za-z][\w-]*(\.[\w-]+)*\.[a-z][a-z0-9]{0,4})$"));

/// Words, and among them the names of files ("pace.rs") and numbers of issues ("#12").
pub(super) fn words_and_names(text: &str) -> bool {
    let named = |each: &str| {
        let name = each.trim_end_matches([',', ':']);
        NAMED.is_match(name) && (name.starts_with('#') || plain(name))
    };
    !text.trim().is_empty() && text.split_whitespace().all(|each| only_words(each) || named(each))
}

/// Where a text begins that a command is given (`<<EOF`), with the word it ends at.
pub(super) static HERE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"<<-?\s*(?:'([A-Za-z_]\w*)'|"([A-Za-z_]\w*)"|\\?([A-Za-z_]\w*))"#));

/// What also writes a file, in sed's words (`s/a/b/w out`).
pub(super) static WRITES: LazyLock<Regex> = LazyLock::new(|| pattern(r"(^|[;/}])\s*w\s+\S|^\d+w\s"));

/// "a.rs", "a.rs and b.rs", "a.rs and 3 more", "4 files": the names known of `whole` files.
pub(super) fn list(names: impl IntoIterator<Item = String>, whole: usize) -> String {
    let mut known: Vec<String> = Vec::new();
    for name in names {
        if !known.contains(&name) {
            known.push(name);
        }
    }
    let count = whole.max(known.len());
    match (known.as_slice(), count) {
        ([], 0) => "files".into(),
        ([], 1) => "a file".into(),
        ([], n) => format!("{n} files"),
        ([one], 1) => one.clone(),
        ([one, two], 2) if one.len() + two.len() <= 36 => format!("{one} and {two}"),
        ([one, ..], n) => format!("{one} and {} more", n - 1),
    }
}

static KIND: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:\*\*/)?\*(\.[a-z][a-z0-9]{0,4})$"));

/// Where a tool searches, never for what: "the .rs files in src". A folder or a kind of file is
/// said only of the project's own; elsewhere it may be no code at all.
pub(super) fn searched(path: Option<&str>, kind: Option<&str>) -> String {
    let kind = kind.and_then(|kind| KIND.captures(kind)).map(|found| format!("the {} files", &found[1]));
    let own = path.is_none_or(|path| !path.starts_with(['/', '~', '\\']) && !path.contains(':') && path.split(['/', '\\']).all(|part| part != ".."));
    let folder = path.filter(|_| own).and_then(file);
    let what = kind.unwrap_or_else(|| if own { "the code" } else { "the files" }.into());
    folder.map_or(what.clone(), |folder| format!("{what} in {folder}"))
}

/// A web address's host, and nothing more of it.
pub(super) fn host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    if host.starts_with('[') {
        return Some("a local server".into());
    }
    let host = host.split(':').next()?.trim_start_matches("www.");
    if host == "localhost" || host.starts_with("127.") || host == "0.0.0.0" {
        return Some("a local server".into());
    }
    let named = host.rsplit_once('.').is_some_and(|(_, top)| top.len() >= 2 && top.chars().all(|c| c.is_ascii_alphabetic()));
    (named && plain(host)).then(|| host.to_owned())
}
