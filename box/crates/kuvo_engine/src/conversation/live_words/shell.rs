//! What a shell command does, in plain words: the part of it a person would name. Nothing of the
//! command itself is shown but the names [`super::names`] lets through.

use std::sync::LazyLock;

use regex::Regex;

use super::Words;
use super::names::{self, file, host, is_file, list, pattern, plain, reads_as_file};

/// How deep a command inside a command (`sh -c`, `ssh`) is read.
const DEEPEST: usize = 3;

/// One simple command, and what came before it.
#[derive(Debug)]
struct Simple {
    words: Vec<String>,
    after: After,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum After {
    Pipe,
    Or,
    Else,
}

/// What a part of a command does. The highest rank speaks for the whole of it: what changes
/// something over what looks at something.
#[derive(Clone, Debug, Default)]
struct Act {
    rank: u8,
    doing: &'static str,
    did: &'static str,
    object: String,
    /// The files it reads (its path, and its name where it can be said).
    read: Option<Vec<(String, Option<String>)>>,
    /// Nothing here says what it is.
    unknown: bool,
}

fn act(rank: u8, doing: &'static str, did: &'static str, object: impl Into<String>) -> Option<Act> {
    Some(Act { rank, doing, did, object: object.into(), ..Act::default() })
}

fn testing(what: Option<String>) -> Option<Act> {
    match what {
        Some(what) => act(60, "Testing", "Tested", what),
        None => act(60, "Running", "Ran", "the tests"),
    }
}

fn building(what: Option<String>) -> Option<Act> {
    act(55, "Building", "Built", what.unwrap_or_else(|| "the project".into()))
}

fn checking(what: Option<String>) -> Option<Act> {
    act(54, "Checking", "Checked", what.unwrap_or_else(|| "the code".into()))
}

fn small_script() -> Option<Act> {
    act(38, "Running", "Ran", "a small script")
}

fn installing(what: Vec<String>) -> Option<Act> {
    let count = what.len();
    act(70, "Installing", "Installed", if what.is_empty() { "packages".into() } else { list(what, count) })
}

/// The words of a whole command.
pub(super) fn words(command: &str) -> Words {
    let Act { doing, did, object, read, .. } = shell(command, 0);
    let mut words = Words::new(doing, did, object);
    if let Some(files) = read {
        words = words.of(files.into_iter().map(|(path, _)| path).collect());
    }
    words
}

fn unknown() -> Act {
    Act { doing: "Running", did: "Ran", object: "a command".into(), unknown: true, ..Act::default() }
}

fn shell(command: &str, depth: usize) -> Act {
    let (text, bodies) = here_documents(command);
    let (mut acts, mut named) = (Vec::new(), None);
    let own: Vec<&str> = MAKES.captures_iter(&text).filter_map(|made| made.get(1)).map(|name| name.as_str()).collect();
    let (mut unsure, mut loops, mut opaque, mut sleeps) = (false, false, false, 0f64);
    for Simple { words: given, after } in split(&text) {
        let lead = given[0].clone();
        let words = unwrap(given.clone());
        let head = words.first().map(|word| base(word)).unwrap_or_default().to_owned();
        if after == After::Pipe && filters(&head) && !has_body(given.last()) && !(base(&given[0]) == "sed" && in_place(&given)) {
            continue;
        }
        match lead.as_str() {
            "then" | "else" | "elif" => unsure = true,
            "fi" => unsure = false,
            "while" | "until" => loops = true,
            _ => {}
        }
        if words.is_empty() {
            continue;
        }
        opaque |= words[0].strip_prefix('$').is_some_and(|name| name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '{'));
        if head == "sleep" {
            sleeps = sleeps.max(seconds(words.get(1)));
        }
        match one(&words, &bodies, depth) {
            // (A loop left behind isn't waited for.)
            Some(act) if lead == "nohup" && act.doing == "Waiting" => {}
            None => {
                let says = head.starts_with(|c: char| c.is_ascii_alphanumeric()) && !silent(&head) && !filters(&head) && !own.contains(&head.as_str());
                if named.is_none() && says && after != After::Or {
                    named = Some(head);
                }
            }
            // (What runs only if something else didn't may never have run.)
            Some(act) if (after == After::Or || unsure) && act.rank >= 20 && act.read.is_none() => {}
            Some(act) => acts.push(act),
        }
    }
    // (The first of equals: what follows it often only shows what it did.)
    let Some(top) = acts.iter().rev().max_by_key(|act| act.rank).cloned() else {
        return match named.filter(|name| (2..=21).contains(&name.len()) && name.starts_with(|c: char| c.is_ascii_lowercase()) && plain(name)) {
            Some(name) => Act { rank: 30, object: name, unknown: false, ..unknown() },
            None => unknown(),
        };
    };
    if opaque && top.rank <= 13 {
        return Act { rank: 14, ..unknown() };
    }
    if loops && sleeps > 0. && top.rank <= 33 {
        return Act { rank: 19, doing: "Waiting", did: "Waited", object: "for something to finish".into(), ..Act::default() };
    }
    if sleeps >= 5. && (top.rank <= 18 || top.rank == 30 && sleeps >= 20.) {
        let long = if sleeps < 120. { format!("{} s", sleeps.round()) } else { format!("{} min", (sleeps / 60.).round()) };
        return Act { rank: 19, doing: "Waiting", did: "Waited", object: long, ..Act::default() };
    }
    if top.rank <= 18 {
        let files: Vec<_> = acts.into_iter().filter_map(|act| act.read).flatten().collect();
        if !files.is_empty() {
            return reading(files);
        }
    }
    top
}

fn reading(files: Vec<(String, Option<String>)>) -> Act {
    let mut paths: Vec<&str> = files.iter().map(|(path, _)| path.as_str()).collect();
    paths.sort_unstable();
    paths.dedup();
    let whole = paths.len();
    let object = list(files.iter().filter_map(|(_, name)| name.clone()), whole);
    Act { rank: 17, doing: "Reading", did: "Read", object, read: Some(files), unknown: false }
}

fn seconds(word: Option<&String>) -> f64 {
    let Some(word) = word else { return 1. };
    let (number, times) = match word.strip_suffix(['s', 'm', 'h']) {
        Some(number) => (number, match word.as_bytes().last() { Some(b'm') => 60., Some(b'h') => 3600., _ => 1. }),
        None => (word.as_str(), 1.),
    };
    number.parse::<f64>().map_or(1., |number| number * times)
}

static ONLY_IMPORTS: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*import [\w., ]+;?\s*$"));

/// A function the command makes for itself: its name says nothing to anyone else.
static MAKES: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?m)(?:^|[;&|{(]|\bfunction)\s*([A-Za-z_][\w-]*)\s*\(\)\s*\{"));

static HERE: LazyLock<Regex> = LazyLock::new(|| pattern(r#"<<-?\s*(?:'([A-Za-z_]\w*)'|"([A-Za-z_]\w*)"|\\?([A-Za-z_]\w*))"#));
const BODY: &str = "__HERE";

/// The command with each here-document's body taken out, a mark in its place.
fn here_documents(command: &str) -> (String, Vec<String>) {
    let (mut out, mut bodies) = (Vec::new(), Vec::new());
    let lines: Vec<&str> = command.split('\n').collect();
    let mut at = 0;
    while let Some(line) = lines.get(at) {
        at += 1;
        let found = HERE.captures(line).filter(|_| !line.contains("<<<"));
        let end = found.as_ref().and_then(|found| found.iter().skip(1).flatten().next()).map(|end| end.as_str());
        // (A shift, `1<<n`, ends nowhere.)
        let long = end.and_then(|end| lines[at..].iter().position(|line| line.trim() == end));
        let (Some(whole), Some(long)) = (found.as_ref().and_then(|found| found.get(0)), long) else {
            out.push((*line).to_owned());
            continue;
        };
        out.push(format!("{} {BODY}{} {}", &line[..whole.start()], bodies.len(), &line[whole.end()..]));
        bodies.push(lines[at..at + long].join("\n"));
        at += long + 1;
    }
    (out.join("\n"), bodies)
}

fn body_of(word: &str) -> Option<usize> {
    word.strip_prefix(BODY)?.parse().ok()
}

fn has_body(word: Option<&String>) -> bool {
    word.is_some_and(|word| body_of(word).is_some())
}

/// Splits a command into its simple ones, with quotes and `$(…)` taken care of.
fn split(command: &str) -> Vec<Simple> {
    let c: Vec<char> = command.chars().collect();
    let mut all = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut after = After::Else;
    let mut i = 0;
    let at = |i: usize| c.get(i).copied();
    // Past the bracket that closes the one at `from`.
    let closes = |from: usize| {
        let (mut depth, mut i) = (0usize, from);
        while let Some(x) = at(i) {
            match x {
                '\\' => i += 1,
                '\'' => while { i += 1; at(i).is_some_and(|x| x != '\'') } {},
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        i
    };
    macro_rules! end {
        ($after:expr, $line:expr) => {{
            words.extend(word.take());
            let some = !words.is_empty();
            if some {
                all.push(Simple { words: std::mem::take(&mut words), after });
            }
            if some || !$line {
                after = $after;
            }
        }};
    }
    while let Some(x) = at(i) {
        let next = at(i + 1);
        match x {
            '\\' => {
                if next != Some('\n') {
                    word.get_or_insert_default().extend(next);
                }
                i += 1;
            }
            '\'' => {
                let word = word.get_or_insert_default();
                i += 1;
                while let Some(x) = at(i).filter(|x| *x != '\'') {
                    word.push(x);
                    i += 1;
                }
            }
            '"' => {
                word.get_or_insert_default();
                i += 1;
                while let Some(x) = at(i).filter(|x| *x != '"') {
                    let word = word.get_or_insert_default();
                    if x == '\\' && at(i + 1).is_some_and(|next| "\"\\$`".contains(next)) {
                        i += 1;
                        word.extend(at(i));
                    } else if x == '$' && at(i + 1) == Some('(') {
                        word.push_str("$()");
                        i = closes(i + 1);
                    } else {
                        word.push(x);
                    }
                    i += 1;
                }
            }
            '$' | '<' | '>' if next == Some('(') => {
                word.get_or_insert_default().push_str("$()");
                i = closes(i + 1);
            }
            '`' => {
                word.get_or_insert_default().push_str("$()");
                i += 1;
                while at(i).is_some_and(|x| x != '`') {
                    i += 1;
                }
            }
            '#' if word.is_none() => {
                while at(i).is_some_and(|x| x != '\n') {
                    i += 1;
                }
                end!(After::Else, true);
            }
            '&' if next == Some('>') => word = Some("&".into()),
            ';' | '\n' | '&' | '|' => {
                let twice = x != '\n' && next == Some(x);
                i += usize::from(twice || x == '|' && next == Some('&'));
                let next = match (x, twice) {
                    ('|', true) => After::Or,
                    ('|', false) => After::Pipe,
                    _ => After::Else,
                };
                end!(next, x == '\n');
            }
            '(' if word.as_ref().is_some_and(|word| word.ends_with('=') || next == Some(')')) => {
                i = closes(i);
                if let Some(word) = word.as_mut().filter(|word| !word.ends_with('=')) {
                    *word = "function".into();
                }
            }
            '(' | ')' => end!(After::Else, false),
            _ if x.is_whitespace() => words.extend(word.take()),
            '>' => {
                let mut to = String::from(">");
                match word.take() {
                    Some(fd) if fd.len() == 1 && fd.chars().all(|c| c.is_ascii_digit() || c == '&') => to.insert_str(0, &fd),
                    other => words.extend(other),
                }
                if at(i + 1) == Some('>') {
                    to.push('>');
                    i += 1;
                }
                if at(i + 1) == Some('|') {
                    i += 1;
                }
                if at(i + 1) == Some('&') {
                    i += 1;
                    while at(i + 1).is_some_and(|x| !x.is_whitespace() && !";|)".contains(x)) {
                        i += 1;
                    }
                } else {
                    words.push(to);
                }
            }
            '<' => {
                words.extend(word.take());
                words.push("<".into());
            }
            _ => word.get_or_insert_default().push(x),
        }
        i += 1;
    }
    end!(After::Else, false);
    let _ = after;
    all
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Commands that only run another.
fn wraps(head: &str) -> bool {
    matches!(
        head,
        "sudo" | "time" | "nohup" | "exec" | "command" | "builtin" | "caffeinate" | "stdbuf" | "setsid" | "unbuffer" | "noglob" | "xcrun"
            | "lockf" | "flock" | "taskpolicy" | "nice" | "timeout" | "gtimeout" | "env" | "xargs" | "npx" | "bunx" | "uvx" | "pnpx"
    )
}

/// Commands somebody's own script is often given to run.
fn runs_things(head: &str) -> bool {
    matches!(
        head,
        "node" | "bun" | "deno" | "npm" | "pnpm" | "yarn" | "cargo" | "swift" | "xcodebuild" | "pytest" | "python" | "python3" | "go"
            | "make" | "sh" | "bash" | "zsh" | "gradle" | "mvn" | "dotnet" | "ruby" | "php"
    ) || cargo_script(head)
}

fn cargo_script(head: &str) -> bool {
    head.strip_prefix("cargo-").and_then(|rest| rest.strip_suffix(".sh")).is_some_and(|name| !name.is_empty())
}

/// `NAME=value`, before a command.
fn assigns(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let name = name.strip_suffix('+').unwrap_or(name);
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The command itself, without what only wraps it.
fn unwrap(mut w: Vec<String>) -> Vec<String> {
    for _ in 0..12 {
        let Some(first) = w.first() else { break };
        let head = base(first).to_owned();
        if assigns(first) || matches!(first.as_str(), "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{" | "}" | "done" | "fi" | "esac") {
            w.remove(0);
            continue;
        }
        if wraps(&head) {
            w.remove(0);
            while let Some(word) = w.first() {
                let long = word.trim_end_matches(['s', 'm', 'h']);
                let number = !long.is_empty() && long.chars().all(|c| c.is_ascii_digit() || c == '.');
                if !word.starts_with('-') && !number && !assigns(word) {
                    break;
                }
                let flag = w.remove(0);
                let takes = matches!(flag.as_str(), "-n" | "-c" | "-k" | "-s" | "-I" | "-P" | "-L" | "-u" | "-t" | "-p");
                if takes && w.len() > 1 && head != "npx" {
                    w.remove(0);
                }
            }
            if matches!(head.as_str(), "lockf" | "flock") && !w.is_empty() {
                w.remove(0);
            }
            continue;
        }
        if (first.contains('/') || is_file(first)) && !runs_things(&head) && !head.starts_with("cargo-") {
            let inner = w.iter().enumerate().take(6).skip(1).find(|(_, word)| runs_things(base(word)) && !(is_file(word) && !word.contains('/')));
            if let Some((at, _)) = inner && w.len() > at + 1 {
                w.drain(..at);
                continue;
            }
        }
        break;
    }
    w
}

/// Shell words that say nothing of what a command is for.
fn silent(head: &str) -> bool {
    matches!(
        head,
        "cd" | "pushd" | "popd" | "export" | "unset" | "set" | "source" | "." | "echo" | "printf" | "true" | "false" | ":" | "exit" | "return"
            | "break" | "continue" | "pwd" | "date" | "test" | "[" | "[[" | "]]" | "wait" | "trap" | "local" | "readonly" | "declare" | "typeset"
            | "shopt" | "setopt" | "unsetopt" | "ulimit" | "umask" | "read" | "for" | "case" | "in" | "function" | "alias" | "hash" | "which"
            | "type" | "uname" | "whoami" | "hostname" | "clear" | "tput" | "stty" | "eval" | "disown" | "jobs" | "shift" | "seq" | "yes" | "sync"
            | "basename" | "dirname" | "realpath" | "mktemp"
    )
}

/// Commands that only shape what another printed.
fn filters(head: &str) -> bool {
    matches!(
        head,
        "head" | "tail" | "sort" | "uniq" | "wc" | "cut" | "tr" | "column" | "nl" | "less" | "more" | "fold" | "rev" | "paste" | "tee" | "xxd"
            | "shasum" | "sha256sum" | "md5" | "base64" | "strings" | "cmp" | "grep" | "egrep" | "rg" | "sed" | "awk" | "jq" | "cat" | "perl"
            | "python" | "python3" | "xargs"
    )
}

/// `-i`, with what may be joined to it.
fn in_place(w: &[String]) -> bool {
    w.iter().any(|word| word.strip_prefix('-').is_some_and(|flags| {
        flags.split_once('i').is_some_and(|(before, _)| !before.starts_with('-') && before.chars().all(|c| c.is_ascii_alphanumeric()))
    }))
}

fn has(w: &[String], word: &str) -> bool {
    w.iter().any(|each| each == word)
}

/// What follows `flag`.
fn given<'a>(w: &'a [String], flag: &str) -> Option<&'a str> {
    let at = w.iter().position(|word| word == flag)?;
    w.get(at + 1).map(String::as_str)
}

fn names(files: &[&str]) -> Vec<String> {
    files.iter().filter_map(|path| file(path)).collect()
}

/// The files of `paths`, by name.
fn listed(paths: &[&str]) -> String {
    list(names(paths), paths.len())
}

static TEST: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(^|[-_./])(tests?|spec|conformance|e2e)([-_.]|$)"));
static BUILD: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(^|[-_./])build([-_.]|$)"));

/// The one test file it's given.
fn test_file(args: &[&str]) -> Option<String> {
    let mut files = args.iter().filter(|arg| is_file(arg) && TEST.is_match(arg));
    match (files.next(), files.next()) {
        (Some(one), None) => file(one),
        _ => None,
    }
}

/// The one package it's for.
fn package(w: &[String]) -> Option<String> {
    let after = w.iter().zip(w.iter().skip(1)).filter(|(flag, _)| matches!(flag.as_str(), "-p" | "--package")).map(|(_, name)| name.as_str());
    let mut all = after.chain(w.iter().filter_map(|word| word.strip_prefix("--package=")));
    all.next().filter(|name| all.next().is_none() && plain(name)).map(str::to_owned)
}

static NAMED_IN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r#"(?i)["']((?:[\w@.~+-]+/)*[\w@.+-]+\.(?:rs|tsx?|jsx?|[mc]js|py|md|json|toml|ya?ml|css|html?|swift|sh|txt|sql|go|java|kt|rb|c|h|cpp|svg|csv|lock|plist))["']"#)
});
static WRITES: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"\.write(_text|_bytes|FileSync|File)?\(|writeFile(Sync)?\(|open\([^)]*["'][wa]b?["']"#));

/// A script given in the command itself.
fn script(body: &str) -> Option<Act> {
    if ONLY_IMPORTS.is_match(body) {
        return act(9, "Checking", "Checked", "what’s installed");
    }
    if !WRITES.is_match(body) {
        return small_script();
    }
    let mut paths: Vec<&str> = NAMED_IN.captures_iter(body).filter_map(|found| found.get(1)).map(|path| path.as_str()).collect();
    paths.sort_unstable();
    paths.dedup();
    match paths.as_slice() {
        [one] if file(one).is_some() => act(45, "Editing", "Edited", file(one).unwrap_or_default()),
        _ => act(44, "Editing files", "Edited files", "with a small script"),
    }
}

/// What a script's own name says it does, where it opens with a verb: "check-links.mjs" checks the
/// links. Only verbs that are nothing else, and only plain words after them; else its name is shown.
fn told_by_name(name: &str) -> Option<Act> {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let mut parts = stem.split(['-', '_']);
    let (rank, doing, did) = match parts.next()? {
        "check" | "verify" | "validate" => (47, "Checking", "Checked"),
        "update" => (47, "Updating", "Updated"),
        "generate" => (47, "Generating", "Generated"),
        "create" => (47, "Creating", "Created"),
        "install" => (70, "Installing", "Installed"),
        "fetch" | "download" => (47, "Downloading", "Downloaded"),
        "upload" => (80, "Uploading", "Uploaded"),
        "convert" => (47, "Converting", "Converted"),
        "compare" => (47, "Comparing", "Compared"),
        "remove" | "delete" => (47, "Removing", "Removed"),
        "clean" => (47, "Cleaning", "Cleaned"),
        "render" => (47, "Rendering", "Rendered"),
        "measure" => (47, "Measuring", "Measured"),
        "build" => (55, "Building", "Built"),
        _ => return None,
    };
    let rest: Vec<&str> = parts.collect();
    let words = !rest.is_empty()
        && rest.len() <= 3
        && rest.iter().all(|word| word.len() >= 3 && word.chars().all(|c| c.is_ascii_lowercase()) && !matches!(*word, "all" | "and" | "for" | "with" | "from" | "into" | "built"));
    let object = rest.join(" ");
    let the = if object.ends_with('s') { "" } else { "the " };
    (words && plain(&object)).then(|| act(rank, doing, did, format!("{the}{object}"))).flatten()
}

/// Running a script or a program by its path.
fn run(path: &str, w: &[String]) -> Option<Act> {
    let name = file(path);
    let kind = base(path);
    let first = w.iter().position(|word| word == path).and_then(|at| w.get(at + 1)).map_or("", String::as_str);
    let looks = matches!(first, "status" | "list" | "ls" | "show" | "info" | "help" | "version" | "--help" | "-h" | "--version" | "--dry-run" | "--check");
    if looks {
        return act(12, "Checking", "Checked", name.unwrap_or_else(|| "a program".into()));
    }
    if TEST.is_match(kind) {
        return testing(name.filter(|_| kind.contains(".test.") || kind.contains(".spec.")));
    }
    if let Some(told) = told_by_name(kind) {
        return Some(told);
    }
    if BUILD.is_match(kind) {
        return building(None);
    }
    let shown = name.filter(|name| is_file(path) || !name.starts_with(|c: char| c.is_ascii_uppercase() || c == '$'));
    act(47, "Running", "Ran", shown.unwrap_or_else(|| "a program".into()))
}

fn look<'a>(files: impl IntoIterator<Item = &'a str>) -> Option<Act> {
    let files: Vec<_> = files
        .into_iter()
        .filter(|path| body_of(path).is_none() && !path.starts_with("/dev/") && !path.starts_with(['<', '>']) && *path != "$()")
        .map(|path| (path.to_owned(), file(path).filter(|name| reads_as_file(name))))
        .collect();
    (!files.is_empty()).then(|| reading(files))
}

fn searching(w: &[String], recursive: bool) -> Option<Act> {
    let (mut pattern, mut places, mut recursive, mut lists) = (None, Vec::new(), recursive, false);
    let mut words = w.iter().skip(1).map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "-e" | "--regexp" => pattern = pattern.or(words.next()),
            "-A" | "-B" | "-C" | "-m" | "-g" | "-t" | "-f" | "-T" | "--glob" | "--type" | "--after-context" | "--before-context" | "--context"
            | "--include" | "--exclude" | "--exclude-dir" | "--max-count" => {
                words.next();
            }
            "--files" => lists = true,
            _ if word.starts_with('-') => recursive |= !word.starts_with("--") && word.contains(['r', 'R']) || word == "--recursive",
            _ if pattern.is_none() && !lists => pattern = Some(word),
            _ => places.push(word),
        }
    }
    if lists {
        return act(15, "Looking for", "Looked for", "files");
    }
    if !places.is_empty() && places.iter().all(|place| is_file(place)) {
        return look(places);
    }
    if places.is_empty() && !recursive {
        return None;
    }
    let what = pattern.and_then(names::searched).map_or_else(|| "the files".into(), |what| format!("for {what}"));
    act(16, "Searching", "Searched", what)
}

fn git(w: &[String]) -> Option<Act> {
    let mut at = 1;
    while let Some(word) = w.get(at).filter(|word| word.starts_with('-')) {
        at += if matches!(word.as_str(), "-C" | "-c") { 2 } else { 1 };
    }
    let sub = w.get(at)?.as_str();
    let flags = &w[at + 1..];
    let args: Vec<&str> = flags.iter().map(String::as_str).filter(|word| !word.starts_with('-')).collect();
    let files: Vec<&str> = args.iter().copied().filter(|arg| is_file(arg) && !arg.contains("..") && !arg.starts_with("HEAD") && !arg.starts_with(':')).collect();
    let named = names(&files);
    let first = args.first().copied().unwrap_or_default();
    let changes = || if named.is_empty() { "the changes".into() } else { format!("the changes in {}", list(named.clone(), files.len())) };
    match sub {
        "push" => act(90, "Pushing", "Pushed", "the changes"),
        "commit" => act(50, "Committing", "Committed", "the changes"),
        "merge" if has(flags, "--abort") => act(48, "Undoing", "Undid", "a merge"),
        "merge" => act(49, "Merging", "Merged", "changes"),
        "rebase" | "cherry-pick" | "am" => act(49, "Moving", "Moved", "changes over"),
        "apply" if has(flags, "--check") => act(18, "Checking", "Checked", "a patch"),
        "apply" => act(46, "Applying", "Applied", "a patch"),
        "revert" => act(49, "Undoing", "Undid", "a commit"),
        "clone" => act(60, "Downloading", "Downloaded", "a project"),
        "fetch" | "pull" => act(40, "Getting", "Got", "the latest changes"),
        "add" => act(23, "Getting", "Got", "the changes ready to commit"),
        "stash" if matches!(first, "list" | "show") => act(14, "Looking", "Looked", "at the changes"),
        "stash" if matches!(first, "pop" | "apply") => act(40, "Bringing", "Brought", "back changes set aside"),
        "stash" => act(40, "Setting", "Set", "changes aside"),
        "checkout" | "restore" if sub == "restore" || has(flags, "--") => act(40, "Restoring", "Restored", list(named, files.len())),
        "checkout" | "switch" => act(40, "Switching", "Switched", "branches"),
        "reset" => act(40, "Undoing", "Undid", "changes"),
        "worktree" => match first {
            "add" => act(40, "Making", "Made", "a separate copy of the project"),
            "remove" | "prune" => act(40, "Removing", "Removed", "a copy of the project"),
            _ => act(10, "Looking", "Looked", "at the project’s copies"),
        },
        "grep" => match searching(&w[at..], true)? {
            Act { read: Some(_), .. } => act(16, "Searching", "Searched", "the files"),
            found => Some(found),
        },
        "show" => {
            let versions: Vec<&str> = args.iter().copied().filter(|arg| !arg.starts_with(':') && arg.split_once(':').is_some_and(|(_, path)| !path.is_empty())).collect();
            if versions.is_empty() { act(14, "Looking at", "Looked at", changes()) } else { look(versions) }
        }
        "diff" => act(14, "Looking at", "Looked at", changes()),
        "status" => act(11, "Looking at", "Looked at", "the changes"),
        "log" | "blame" | "shortlog" | "reflog" => {
            let of = match named.as_slice() { [one] => format!("the history of {one}"), _ => "the history".into() };
            act(13, "Looking at", "Looked at", of)
        }
        "branch" | "tag" if flags.iter().any(|flag| matches!(flag.as_str(), "-d" | "-D" | "--delete")) => {
            act(40, "Deleting", "Deleted", if sub == "tag" { "a tag" } else { "a branch" })
        }
        "branch" => act(10, "Looking at", "Looked at", "the branches"),
        "tag" if first.is_empty() || has(flags, "-l") || has(flags, "--list") => act(10, "Looking at", "Looked at", "the tags"),
        "tag" => act(40, "Tagging", "Tagged", "a version"),
        "init" => act(40, "Starting", "Started", "a repository"),
        "config" => act(9, "Checking", "Checked", "Git’s settings"),
        _ => act(9, "Looking at", "Looked at", "the project’s history"),
    }
}

/// What one command does; none where it says nothing.
fn one(given_words: &[String], bodies: &[String], depth: usize) -> Option<Act> {
    let redirects = |word: &str| matches!(word, "<" | ">" | ">>") || matches!(word.as_bytes(), [b'0'..=b'9' | b'&', b'>', ..]);
    let to = given_words.iter().zip(given_words.iter().skip(1)).find(|(word, _)| matches!(word.as_str(), ">" | ">>" | "1>" | "1>>" | "&>" | "&>>")).map(|(_, to)| to.as_str());
    let w: Vec<String> = given_words
        .iter()
        .enumerate()
        .filter(|(at, word)| !redirects(word) && !(*at > 0 && redirects(&given_words[at - 1]) && body_of(word).is_none()))
        .map(|(_, word)| word.clone())
        .collect();
    let first = w.first()?.as_str();
    let head = base(first);
    let args: Vec<&str> = w.iter().skip(1).map(String::as_str).filter(|word| !word.starts_with('-') && body_of(word).is_none()).collect();
    let sub = args.first().copied().unwrap_or_default();
    let body = w.iter().find_map(|word| body_of(word)).and_then(|at| bodies.get(at)).map(String::as_str);
    let files = || -> Vec<&str> { args.iter().copied().filter(|arg| is_file(arg)).collect() };
    let written = to.filter(|to| !["/dev/", "/tmp/", "/private/tmp/"].iter().any(|scratch| to.starts_with(scratch)));

    if silent(head) {
        let name = written.filter(|to| matches!(head, "echo" | "printf") && is_file(to) && !to.ends_with(".pid")).and_then(file)?;
        return act(30, "Writing", "Wrote", name);
    }
    if w.len() == 2 && matches!(w[1].as_str(), "--version" | "-version" | "version" | "-v" | "-V") {
        return act(9, "Checking", "Checked", "what’s installed");
    }
    match head {
        "sh" | "bash" | "zsh" | "fish" | "dash" => {
            let inline = w.iter().position(|word| word.strip_prefix('-').is_some_and(|flags| flags.ends_with('c') && flags.chars().all(|c| c.is_ascii_alphabetic())));
            let within = |command: &str| (depth < DEEPEST).then(|| shell(command, depth + 1)).filter(|act| !act.unknown || act.rank > 0).or_else(|| small_script());
            if let Some(command) = inline.and_then(|at| w.get(at + 1)) {
                return within(command);
            }
            if has(&w, "-n") && !args.is_empty() {
                return checking(file(sub)).map(|act| Act { rank: 19, ..act });
            }
            match body {
                Some(body) if args.is_empty() => within(body),
                _ if is_file(sub) => run(sub, &w),
                _ => act(47, "Running", "Ran", "a small script"),
            }
        }
        "ssh" => {
            let mut at = 1;
            while let Some(flag) = w.get(at).filter(|word| word.starts_with('-')) {
                at += if flag.len() == 2 && "opilFJLRDWbcmEeQSwBI".contains(&flag[1..]) { 2 } else { 1 };
            }
            let there = w.get(at + 1..).unwrap_or_default().iter().filter(|word| body_of(word).is_none()).cloned().collect::<Vec<_>>().join(" ");
            let command = if there.is_empty() { body.unwrap_or_default() } else { &there };
            let within = (depth < DEEPEST && !command.is_empty()).then(|| shell(command, depth + 1)).filter(|act| !act.unknown);
            match within {
                Some(within) => {
                    let object = format!("{} on another computer", within.object).trim().to_owned();
                    Some(Act { rank: within.rank.max(36), object, read: None, ..within })
                }
                None => act(36, "Working", "Worked", "on another computer"),
            }
        }
        "scp" | "rsync" => act(34, "Copying", "Copied", "files"),
        "cat" | "bat" => {
            if body.is_none() && to.is_none() {
                return look(args);
            }
            let to = to.filter(|to| !to.starts_with("/dev/"))?;
            act(45, "Writing", "Wrote", file(to).filter(|name| reads_as_file(name)).unwrap_or_else(|| "a file".into()))
        }
        "tee" => act(45, "Writing", "Wrote", file(sub).filter(|name| reads_as_file(name)).unwrap_or_else(|| "a file".into())),
        "head" | "tail" | "nl" | "less" | "more" | "wc" | "file" | "stat" | "xxd" | "strings" | "shasum" | "sha256sum" | "md5" | "plutil" | "otool" => {
            look(args.into_iter().filter(|arg| !arg.trim_start_matches('+').starts_with(|c: char| c.is_ascii_digit()) || is_file(arg)))
        }
        "sed" | "perl" => {
            let files = files();
            if in_place(&w) {
                return act(45, "Editing", "Edited", listed(&files));
            }
            if head == "perl" && files.is_empty() {
                return small_script();
            }
            if has(&w, "-e") || has(&w, "-f") { look(files) } else { look(args.into_iter().skip(1)) }
        }
        "awk" | "gawk" | "jq" | "yq" | "column" | "sort" | "uniq" | "cut" | "tr" => {
            let skip = usize::from(matches!(head, "awk" | "gawk" | "jq" | "yq"));
            look(args.into_iter().skip(skip).filter(|arg| is_file(arg)))
        }
        "diff" | "cmp" => {
            let named = names(&args);
            let what = match named.as_slice() {
                [one, two] if one != two => list([one.clone(), two.clone()], 2),
                [one, ..] => format!("versions of {one}"),
                [] => "files".into(),
            };
            act(18, "Comparing", "Compared", what)
        }
        "grep" | "egrep" | "fgrep" => searching(&w, false),
        "rg" | "ag" | "ack" => searching(&w, true),
        "find" | "fd" | "mdfind" => {
            if has(&w, "-delete") {
                return act(30, "Deleting", "Deleted", "files");
            }
            if let Some(at) = w.iter().position(|word| matches!(word.as_str(), "-exec" | "-execdir" | "-x")) {
                let inner = unwrap(w[at + 1..].to_vec());
                if let Some(act) = one(&inner, bodies, depth).filter(|act| act.rank >= 20) {
                    let object = if act.object.is_empty() || act.object.contains("{}") { "files".into() } else { act.object };
                    return Some(Act { object, ..act });
                }
            }
            let name = given(&w, "-name").or_else(|| given(&w, "-iname")).and_then(file);
            act(15, "Looking for", "Looked for", name.unwrap_or_else(|| "files".into()))
        }
        "ls" | "tree" | "du" | "df" | "eza" => match args.as_slice() {
            _ if head == "df" => act(10, "Looking", "Looked", "at the disk space"),
            [one] if !is_file(one) && file(one).is_some() => act(10, "Looking", "Looked", format!("in {}", file(one).unwrap_or_default())),
            _ => act(10, "Looking", "Looked", "through the files"),
        },
        "git" => git(&w),
        "gh" => match (sub, args.get(1).copied().unwrap_or_default()) {
            ("pr", "create") => act(80, "Opening", "Opened", "a pull request"),
            ("pr", "merge") => act(85, "Merging", "Merged", "a pull request"),
            ("release", "create" | "upload" | "edit") => act(90, "Publishing", "Published", "a release"),
            ("issue", "create") => act(80, "Filing", "Filed", "an issue"),
            _ => act(33, "Checking", "Checked", "GitHub"),
        },
        "curl" | "wget" | "http" => {
            let address = args.iter().copied().find(|arg| arg.starts_with("http:") || arg.starts_with("https:") || arg.starts_with("localhost") || host(arg).is_some() && !arg.contains(' '));
            let sends = w.iter().enumerate().any(|(at, word)| {
                matches!(word.as_str(), "-d" | "-F" | "-T" | "--json" | "--form")
                    || word.starts_with("--data")
                    || matches!(word.as_str(), "-X" | "--request") && w.get(at + 1).is_some_and(|method| !matches!(method.as_str(), "GET" | "HEAD"))
            });
            let object = address.and_then(host).unwrap_or_else(|| "a web address".into());
            if sends { act(33, "Calling", "Called", object) } else { act(33, "Checking", "Checked", object) }
        }
        "python" | "python3" | "node" | "deno" | "ruby" | "php" | "tsx" | "ts-node" | "osascript" | "swift" | "uv" => language(head, &w, &args, body),
        "bun" if is_file(sub) || has(&w, "-e") => language(head, &w, &args, body),
        _ if head == "cargo" || cargo_script(head) => {
            let what = args.iter().copied().find(|arg| {
                matches!(*arg, "test" | "nextest" | "build" | "check" | "clippy" | "fmt" | "run" | "install" | "add" | "update" | "doc" | "bench" | "tree" | "metadata")
            });
            let package = package(&w);
            match what {
                Some("test" | "nextest") => testing(package),
                Some("build" | "doc") => building(package),
                Some("check" | "clippy") => checking(package),
                Some("fmt") => act(42, "Tidying", "Tidied", "the code"),
                Some("run") => act(40, "Running", "Ran", package.unwrap_or_else(|| "the project".into())),
                Some("bench") => act(47, "Measuring", "Measured", package.unwrap_or_else(|| "the project".into())),
                Some("install" | "add" | "update") => installing(args.get(1).filter(|name| plain(name)).map(|name| (*name).to_owned()).into_iter().collect()),
                _ => act(12, "Looking", "Looked", "at the packages"),
            }
        }
        "npm" | "pnpm" | "yarn" | "bun" => packages(head, &w, &args),
        "pip" | "pip3" | "brew" | "apt" | "apt-get" | "gem" | "winget" | "choco" | "rustup" if matches!(sub, "install" | "add" | "upgrade" | "update") => {
            installing(args.iter().skip(1).filter(|name| plain(name)).map(|name| (*name).to_owned()).collect())
        }
        "pytest" | "jest" | "vitest" | "playwright" | "phpunit" | "rspec" => testing(test_file(&args)),
        "go" if sub == "test" => testing(test_file(&args)),
        "go" if sub == "build" => building(None),
        "go" if sub == "vet" => checking(None),
        "go" if sub == "run" => act(40, "Running", "Ran", "the project"),
        "xcodebuild" if args.iter().any(|arg| arg.starts_with("test")) => testing(None),
        "make" | "just" if TEST.is_match(sub) => testing(None),
        "make" | "just" if matches!(sub, "lint" | "check") => checking(None),
        "make" | "just" if sub == "clean" => act(30, "Cleaning", "Cleaned", "up the build"),
        "make" | "cmake" | "ninja" | "xcodebuild" | "gradle" | "gradlew" | "mvn" | "webpack" | "esbuild" | "vite" | "rollup" | "dotnet" => building(None),
        "docker" if sub == "build" => building(None),
        "swiftc" | "rustc" | "gcc" | "clang" => {
            let files = files();
            building(Some(if files.is_empty() { "a program".into() } else { listed(&files) }))
        }
        "tsc" | "eslint" | "shellcheck" | "ruff" | "mypy" | "clippy" | "biome" | "swiftlint" | "oxlint" => {
            checking(match args.as_slice() { [one] if is_file(one) => file(one), _ => None })
        }
        "prettier" | "rustfmt" | "black" | "gofmt" | "swiftformat" => act(42, "Tidying", "Tidied", "the code"),
        "wrangler" | "vercel" | "netlify" | "fly" | "flyctl" | "firebase" => {
            if matches!(sub, "deploy" | "publish") || head == "vercel" && sub.is_empty() {
                act(90, "Deploying", "Deployed", "the site")
            } else {
                act(33, "Checking", "Checked", head)
            }
        }
        "sqlite3" | "psql" | "mysql" | "duckdb" | "redis-cli" | "mongosh" => {
            let said = format!("{} {}", args.join(" "), body.unwrap_or_default()).to_lowercase();
            let changes = said.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| matches!(word, "insert" | "update" | "delete" | "drop" | "alter" | "create"));
            if changes { act(45, "Changing", "Changed", "a database") } else { act(20, "Looking", "Looked", "in a database") }
        }
        "apply_patch" => {
            let files = body.map(patched).unwrap_or_default();
            act(45, "Editing", "Edited", listed(&files))
        }
        "touch" => act(24, "Making", "Made", listed(&args)),
        "mkdir" => act(5, "Making", "Made", "a folder"),
        "cp" | "ditto" => moved("Copying", "Copied", &args),
        "mv" => moved("Moving", "Moved", &args),
        "ln" => moved("Linking", "Linked", &args),
        "rm" | "rmdir" | "trash" | "unlink" => {
            let named = match args.as_slice() { [one] => file(one), _ => None };
            act(22, "Deleting", "Deleted", named.unwrap_or_else(|| "files".into()))
        }
        "chmod" | "chown" | "xattr" => act(5, "Changing", "Changed", "file permissions"),
        "kill" | "pkill" | "killall" if has(&w, "-0") => act(8, "Checking", "Checked", "what’s running"),
        "kill" | "pkill" | "killall" => act(26, "Stopping", "Stopped", "a process"),
        "log" | "journalctl" => act(12, "Looking", "Looked", "at the system log"),
        "launchctl" | "systemctl" if matches!(sub, "start" | "restart" | "stop" | "enable" | "disable" | "kickstart" | "bootstrap" | "bootout" | "load" | "unload") => {
            act(26, "Changing", "Changed", "a background service")
        }
        "ps" | "pgrep" | "lsof" | "top" | "uptime" | "vm_stat" | "launchctl" | "systemctl" | "netstat" | "memory_pressure" | "sysctl" => act(8, "Checking", "Checked", "what’s running"),
        "man" => act(17, "Reading", "Read", args.last().filter(|name| plain(name)).map_or_else(|| "a manual".into(), |name| format!("the manual for {name}"))),
        "sleep" => act(3, "Waiting", "Waited", ""),
        "identify" => act(12, "Looking", "Looked", "at an image"),
        "sips" if has(&w, "-g") => act(12, "Looking", "Looked", "at an image"),
        "sips" | "magick" | "convert" => act(28, "Working on", "Worked on", "an image"),
        "ffprobe" => act(12, "Looking", "Looked", "at a video"),
        "ffmpeg" => act(28, "Working on", "Worked on", "a video"),
        "screencapture" => act(40, "Taking", "Took", "a screenshot"),
        "unzip" | "gunzip" => act(28, "Unpacking", "Unpacked", "an archive"),
        "tar" if w.get(1).is_some_and(|flags| flags.trim_start_matches('-').starts_with('x') || flags.starts_with('-') && !flags.starts_with("--") && flags.contains('x')) => {
            act(28, "Unpacking", "Unpacked", "an archive")
        }
        "tar" if w.get(1).is_some_and(|flags| flags.trim_start_matches('-').starts_with('t')) => act(12, "Looking", "Looked", "in an archive"),
        "tar" | "zip" | "gzip" => act(28, "Packing", "Packed", "files"),
        "open" => act(28, "Opening", "Opened", if sub.contains("://") { host(sub) } else { file(sub) }.unwrap_or_else(|| "a file".into())),
        "docker" | "podman" | "kubectl" => act(33, "Using", "Used", head),
        _ if first.contains('/') || is_file(first) => run(first, &w),
        _ => None,
    }
}

fn moved(doing: &'static str, did: &'static str, args: &[&str]) -> Option<Act> {
    let named = match args { [one, _] => file(one), _ => None };
    act(24, doing, did, named.unwrap_or_else(|| "files".into()))
}

/// The files a patch names.
pub(super) fn patched(patch: &str) -> Vec<&str> {
    patch.lines().filter_map(|line| ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|mark| line.strip_prefix(mark))).map(str::trim).collect()
}

/// A language's own command: its tests, a script in the command, or a file it runs.
fn language(head: &str, w: &[String], args: &[&str], body: Option<&str>) -> Option<Act> {
    let sub = args.first().copied().unwrap_or_default();
    if head == "node" && has(w, "--test") || head == "deno" && sub == "test" {
        return testing(test_file(args));
    }
    match (head, sub) {
        ("swift", "test") => return testing(None),
        ("swift", "build") => return building(None),
        ("uv", "sync" | "add" | "pip") => return installing(Vec::new()),
        ("uv", "run") if args.len() > 1 => {
            let at = w.iter().position(|word| word == args[1]).unwrap_or(0);
            return one(&unwrap(w[at..].to_vec()), &[], DEEPEST).or_else(small_script);
        }
        _ => {}
    }
    if head.starts_with("python") {
        match given(w, "-m") {
            Some("pytest" | "unittest") => return testing(test_file(args)),
            Some("http.server") => return act(40, "Starting", "Started", "a local server"),
            Some("pip") => return installing(Vec::new()),
            Some("py_compile") => return checking(args.iter().copied().find(|arg| is_file(arg)).and_then(file)).map(|act| Act { rank: 19, ..act }),
            Some("json.tool") => return look(args.iter().copied().filter(|arg| is_file(arg))),
            _ => {}
        }
    }
    if head == "node" && has(w, "--check") {
        return checking(file(sub)).map(|act| Act { rank: 19, ..act });
    }
    let inline = w.iter().position(|word| matches!(word.as_str(), "-c" | "-e" | "--eval" | "-p"));
    if let Some(at) = inline {
        return script(w.get(at + 1).map_or("", String::as_str));
    }
    if let Some(body) = body {
        return script(body);
    }
    match args.iter().copied().find(|arg| is_file(arg)) {
        Some(path) => run(path, w),
        None => small_script(),
    }
}

/// npm and its like.
fn packages(head: &str, w: &[String], args: &[&str]) -> Option<Act> {
    let sub = args.first().copied().unwrap_or_default();
    if matches!(sub, "i" | "install" | "ci" | "add") || sub.is_empty() && head == "yarn" {
        return installing(args.iter().skip(1).filter(|name| plain(name)).map(|name| (*name).to_owned()).collect());
    }
    if sub == "publish" {
        return act(90, "Publishing", "Published", "a package");
    }
    let script = if matches!(sub, "run" | "exec" | "x") { args.get(1).copied()? } else { sub };
    let says = |words: &[&str]| words.iter().any(|word| script.contains(word));
    match script {
        "" => None,
        _ if script.starts_with("test") => testing(test_file(args)),
        _ if says(&["build", "bundle", "compile"]) => building(None),
        _ if says(&["lint", "check", "type", "tsc"]) => checking(None),
        _ if ["dev", "start", "serve", "preview"].iter().any(|word| script.starts_with(word)) => act(50, "Starting", "Started", "a local server"),
        "view" | "info" | "ls" | "list" | "outdated" | "why" => act(12, "Looking", "Looked", "at the packages"),
        _ if is_file(script) => run(script, w),
        _ => act(38, "Running", "Ran", if plain(script) { script.to_owned() } else { "a command".into() }),
    }
}
