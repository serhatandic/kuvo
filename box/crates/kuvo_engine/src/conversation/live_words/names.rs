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

/// What a version is called before a file's path (`HEAD:src/a.rs`). (One letter is a Windows disk.)
static VERSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[\w.^~-]{2,}:(.*[./].*)$"));

/// A file's own name, and nothing of where it is: "pace.rs".
pub(super) fn file(path: &str) -> Option<String> {
    let path = VERSION.captures(path).and_then(|found| found.get(1)).map_or(path, |rest| rest.as_str());
    let name = path.rsplit(['/', '\\']).find(|part| !part.is_empty())?;
    (plain(name) && !matches!(name, "." | "..") && !name.starts_with('-')).then(|| name.to_owned())
}

static SCRIPT: LazyLock<Regex> = LazyLock::new(|| pattern(r"\w\.(sh|zsh|bash|command|[cm]?[jt]s|tsx|py|rb|pl|ps1)$"));

/// The name of a script, where its path ends as one's does.
pub(super) fn script_file(path: &str) -> Option<String> {
    file(path).filter(|name| SCRIPT.is_match(name))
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

/// What's said beside a password, or in its place: anything else there may be the one.
const GUARDED: &[&str] = &["password", "passwd", "passphrase", "passcode", "secret", "token", "credential", "pin", "cvv", "otp"];

/// Words and nothing else, so nothing in them can be a path, a value, an option or a secret.
pub(super) fn only_words(text: &str) -> bool {
    let words = |each: &str| {
        let each = each.trim_start_matches(['(', '“', '"', '‘']).trim_end_matches([')', '”', '"', ',', '.', '!', '?']);
        each == "–" || each == "—" || each.len() <= 3 && !each.is_empty() && each.chars().all(|c| c.is_ascii_digit()) || word(each)
    };
    let said: Vec<String> = text.split(|c: char| !c.is_alphanumeric()).map(str::to_lowercase).collect();
    let guarded = said.iter().any(|word| GUARDED.contains(&word.trim_end_matches('s')))
        // ("The key abc", "code 123".)
        || said.windows(2).any(|pair| matches!(pair[0].as_str(), "key" | "pass") && !pair[1].is_empty() || pair[0] == "code" && pair[1].starts_with(|c: char| c.is_ascii_digit()));
    !text.trim().is_empty() && text.split_whitespace().all(words) && !guarded && !secret(text)
}

/// Where a text begins that a command is given (`<<EOF`), with the word it ends at.
pub(super) static HERE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"<<-?\s*(?:'([A-Za-z_]\w*)'|"([A-Za-z_]\w*)"|\\?([A-Za-z_]\w*))"#));

/// What only prints lines of a file, in sed's words.
pub(super) static PRINTS: LazyLock<Regex> = LazyLock::new(|| pattern(r"^((\d+|\$)(,(\d+|\$|\+\d+))?p;?\s*)+$|^/[^/;]*/(,(/[^/;]*/|\d+|\$))?p$"));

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
    // (A word with a digit in it may be a password somebody looks for.)
    let guarded = words.contains(|c: char| c.is_ascii_digit() || "()@".contains(c));
    let shown = (3..=32).contains(&words.chars().count()) && letters && !guarded && plain(&words);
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
