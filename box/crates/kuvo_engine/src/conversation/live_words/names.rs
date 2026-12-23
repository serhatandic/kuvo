//! What a line may name: files, hosts and searched words, only where they read as words and can't
//! be a password, a token or a key. What can't be named safely isn't named at all.

use std::sync::LazyLock;

use regex::Regex;

/// The longest name shown.
const LONGEST: usize = 44;

/// A pattern of this module's own.
pub(super) fn pattern(of: &str) -> Regex {
    Regex::new(of).expect("a pattern of the live line's words")
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)^(sk-|pk_|rk_|gh[opsur]_|github_pat|xox|AKIA|AIza|eyJ|glpat)|^[0-9a-f]{12,}$|^[0-9a-f]{8}-[0-9a-f]{4}-")
});
/// A password said in words: "password is hunter2", "with token=…".
static TOLD: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r#"(?i)(pass(word|wd|phrase|code)?|token|secret|api[ _-]?key|pin)["']?(\s+(to|as))?\s*([:=]|\bis\b)\s*\S|(password|passphrase|passcode)\s+["'\S]*[0-9!$%*]"#)
});

/// Whether `text` may hold a token, a key or an id: nothing of it is shown then.
pub(super) fn secret(text: &str) -> bool {
    TOKEN.is_match(text) || TOLD.is_match(text) || text.split(|c: char| !c.is_ascii_alphanumeric()).any(key_like)
}

fn key_like(word: &str) -> bool {
    let has = |of: fn(&char) -> bool| word.chars().any(|c| of(&c));
    let digits = has(char::is_ascii_digit);
    if !digits {
        return word.len() >= 32;
    }
    let letters = has(char::is_ascii_alphabetic);
    word.len() >= 20 && letters
        || word.len() >= 12 && word.chars().all(|c| c.is_ascii_hexdigit())
        || word.split(|c: char| !c.is_ascii_digit()).any(|run| run.len() >= 9)
        || word.len() >= 10 && has(char::is_ascii_lowercase) && has(char::is_ascii_uppercase) && !camel(word)
}

/// "OAuth2Client": a name in humps, each long enough to be a word of it.
fn camel(word: &str) -> bool {
    let mut humps = 1;
    let mut last = ' ';
    for (at, c) in word.chars().enumerate() {
        if at > 0 && (c.is_ascii_uppercase() || c.is_ascii_digit() && !last.is_ascii_digit()) {
            humps += 1;
        }
        last = c;
    }
    word.len() >= humps * 3
}

/// Whether it reads as a name, and is safe to show.
pub(super) fn plain(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= LONGEST
        && name.chars().all(|c| c.is_alphanumeric() || "_@.+() -".contains(c))
        && !secret(name)
}

static GENERIC: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)^(mod|lib|main|index|page|layout|types|utils|tests?|README|SKILL|AGENTS|package|Cargo|report|styles?|config|settings|run)\.\w+$")
});
/// What a version is called before a file's path (`HEAD:src/a.rs`).
static VERSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[\w.^~-]+:(.*[./].*)$"));

/// A file's name as a line says it: "pace.rs", and with its folder where its own says little
/// ("pace/mod.rs").
pub(super) fn file(path: &str) -> Option<String> {
    let path = VERSION.captures(path).and_then(|found| found.get(1)).map_or(path, |rest| rest.as_str());
    let mut parts: Vec<&str> = path.split(['/', '\\']).filter(|part| !part.is_empty()).collect();
    let name = parts.pop()?;
    if matches!(name, "." | ".." | "~") || !plain(name) {
        return None;
    }
    let folder = parts.pop().filter(|folder| plain(folder) && !matches!(*folder, "." | ".."));
    match folder {
        Some(folder) if GENERIC.is_match(name) => {
            let above = parts.pop().filter(|above| folder == "src" && plain(above) && !matches!(*above, "." | ".."));
            Some(format!("{}/{name}", above.unwrap_or(folder)))
        }
        _ => Some(name.to_owned()),
    }
}

/// Whether an argument is a file's path: its last part ends in an extension.
pub(super) fn is_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    !path.starts_with('-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "_@.+-".contains(c))
        && name.rsplit_once('.').is_some_and(|(_, extension)| {
            extension.len() <= 10 && extension.starts_with(|c: char| c.is_ascii_alphabetic()) && extension.chars().all(|c| c.is_ascii_alphanumeric())
        })
}

/// Whether a name is a file's even with no path: an extension, or one like "Makefile".
pub(super) fn reads_as_file(name: &str) -> bool {
    let extension = name.rsplit_once('.').is_some_and(|(_, e)| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    extension
        || name.len() > 1
            && name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.chars().all(|c| c.is_ascii_alphabetic() || "_-".contains(c))
}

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

static BEFORE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"^(\\[bsSwW<]|\\?[({\["'`]|[\^\s@#.*/-])+"#));
static AFTER: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(\\[bsSwW>][*+]?|\\?[()\[\]{}$"'`]|\.[*+]|[\s:=;,.<*+?/\\])+$"#));
static KEYWORDS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^((pub|fn|struct|class|enum|trait|impl|function|func|def|const|let|var|static|export|async)\s+)+"));
static ESCAPED: LazyLock<Regex> = LazyLock::new(|| pattern(r"\\([.-])"));

/// What's searched for, in quotes, where it reads as words: the first of its choices.
pub(super) fn searched(given: &str) -> Option<String> {
    let first = given.split('|').next()?.trim_end_matches('\\');
    let words = BEFORE.replace(first, "");
    let words = AFTER.replace(&words, "");
    let words = KEYWORDS.replace(&words, "");
    let words = ESCAPED.replace_all(&words, "$1");
    let letters = words.split(|c: char| !c.is_alphabetic()).any(|run| run.chars().count() >= 3);
    // (A short word with a digit in it may be a password somebody looks for.)
    let guarded = words.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| {
        word.len() >= 7 && word.chars().any(|c| c.is_ascii_digit()) && !word.chars().any(|c| c.is_ascii_uppercase())
    });
    let shown = (3..=32).contains(&words.chars().count()) && !words.contains(['(', ')']) && letters && !guarded && plain(&words);
    shown.then(|| format!("“{words}”"))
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
