//! What a shell command does, said only where that's known. A command is often several, and in
//! loops, conditions and brackets: every part is read by itself, and the line says the most telling
//! one Kuvo knows ([`rank`]). A part it doesn't know is left out, and where it knows none it's
//! "Running a command". The program says what's done; a name is said only where the place of the
//! name in that program's form is known too. Nothing here calls itself.
//!
//! This is what goes on, never what came of it: that a part is named doesn't say it ran, or well.

use super::names::{self, file, host, list};
use super::Words;
use crate::mask::sensitive;

/// One command of a line: its words, where its output goes, and whether a text is given to it.
#[derive(Debug, Default)]
struct Simple {
    words: Vec<String>,
    to: Option<String>,
    body: Option<String>,
    /// The commands in its `$(…)`.
    inner: Vec<String>,
}

/// Commands joined by pipes, and where they stand.
#[derive(Debug, Default)]
struct Part {
    piped: Vec<Simple>,
    /// After `||`: it runs only if something else didn't.
    or: bool,
    /// In a loop, and in one that goes on until something is so.
    loops: bool,
    polls: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// It only sets the stage: `cd`, `echo`.
    Nothing,
    Looks,
    Does,
}

#[derive(Clone, Debug, PartialEq)]
struct Act {
    kind: Kind,
    doing: &'static str,
    object: String,
    /// The same with nothing of the command in it: what's said where that can't be shown.
    fixed: &'static str,
    /// Whether it reads files, and which.
    reads: Vec<String>,
}

/// (Its words are Kuvo's own: what's taken from a command is [`named`].)
fn does(doing: &'static str, object: &'static str) -> Option<Act> {
    Some(Act { kind: Kind::Does, doing, object: object.into(), fixed: object, reads: Vec::new() })
}

/// What it does to something the command names; `fixed` where that has no name to show.
fn named(doing: &'static str, object: Option<String>, fixed: &'static str) -> Option<Act> {
    let shown = object.filter(|object| !sensitive(object) && !Words::new(doing, object.as_str()).long());
    Some(Act { object: shown.unwrap_or_else(|| fixed.into()), ..does(doing, fixed)? })
}

fn looks(doing: &'static str, object: &'static str) -> Option<Act> {
    Some(Act { kind: Kind::Looks, ..does(doing, object)? })
}

fn nothing() -> Option<Act> {
    aside("", "")
}

/// It only sets the stage, or is all there is to say.
fn aside(doing: &'static str, object: &'static str) -> Option<Act> {
    Some(Act { kind: Kind::Nothing, ..does(doing, object)? })
}

fn tests() -> Option<Act> {
    does("Running", "the tests")
}

fn checks() -> Option<Act> {
    does("Checking", "the code")
}

fn builds() -> Option<Act> {
    does("Building", "the project")
}

fn tidies() -> Option<Act> {
    does("Tidying", "the code")
}

fn small_script() -> Option<Act> {
    does("Running", SMALL)
}

fn server() -> Option<Act> {
    does("Running", SERVER)
}

fn computer() -> Option<Act> {
    looks("Checking", "this computer")
}

fn processes() -> Option<Act> {
    looks("Checking", "what’s running")
}

const FILES: &str = "through the files";
const SMALL: &str = "a small script";
const SERVER: &str = "a local server";

/// The longest command that's read: of a longer one, its first whole lines.
const LONGEST: usize = 10_000;
/// How many commands within a command are read.
const WITHIN: usize = 40;

/// How telling a part is. A step is named only once it has lasted a while, so what lasts goes before
/// what's over at once.
fn rank(act: &Act) -> u8 {
    match (act.doing, act.object.as_str()) {
        _ if act.kind == Kind::Nothing => 0,
        ("Running", "the tests" | "the benchmarks") => 12,
        ("Building", _) => 11,
        ("Checking", "the code") | ("Tidying", "the code") => 10,
        ("Installing", _) => 9,
        ("Committing" | "Pushing" | "Merging" | "Rebasing" | "Getting" | "Downloading", _) | ("Opening", "a pull request") => 8,
        ("Running", SMALL) => 4,
        ("Running", SERVER) | ("Waiting", _) => 6,
        ("Running", _) | ("Working", _) => 7,
        ("Checking" | "Calling", _) if act.kind == Kind::Does => 4,
        _ if act.kind == Kind::Does => 5,
        ("Searching", _) => 3,
        ("Reading", _) => 2,
        _ => 1,
    }
}

/// The words of a whole command; none where nothing of what it does is known. `held`: it holds a
/// credential, so nothing of it is said.
pub(super) fn words(command: &str, held: bool) -> Option<Words> {
    let (acts, starts) = acts(command);
    let act = telling(acts)?;
    let doing = if starts && act.doing == "Running" { "Starting" } else { act.doing };
    Some(Words::new(doing, if held { act.fixed.to_owned() } else { act.object }))
}

/// The most telling: at a tie the last. What runs only if something else didn't is said only where
/// nothing else is known.
fn telling(acts: Vec<(bool, Act)>) -> Option<Act> {
    let known = |or: bool| acts.iter().filter(move |(only, act)| *only == or && act.kind != Kind::Nothing).map(|(_, act)| act);
    let of = |or: bool| {
        let best = known(or).max_by_key(|act| rank(act))?;
        if best.reads.is_empty() {
            return Some(best.clone());
        }
        reading(known(or).flat_map(|act| act.reads.clone()).collect())
    };
    let last = || acts.iter().rev().map(|(_, act)| act).find(|act| !act.doing.is_empty()).cloned();
    of(false).or_else(|| of(true)).or_else(last)
}

/// What each part known does, whether only if another didn't, and whether all of it is left running.
fn acts(command: &str) -> (Vec<(bool, Act)>, bool) {
    let (text, mut bodies) = here_documents(beginning(command));
    let (mut found, mut starts) = (Vec::new(), None);
    // (What's within is shorter each time, and only so many are read.)
    let mut texts = std::collections::VecDeque::from([(false, text)]);
    let mut read = 0;
    while let Some((or, text)) = texts.pop_front().filter(|_| read < WITHIN) {
        read += 1;
        let (parts, left) = split(&text, &mut bodies);
        starts.get_or_insert(left);
        for part in &parts {
            let or = or || part.or;
            for simple in &part.piped {
                let w = within(&simple.words).unwrap_or_default();
                if let Some(inner) = w.first().filter(|head| is_shell(base(head))).and_then(|_| w.iter().position(|word| matches!(word.as_str(), "-c" | "-lc" | "-ic" | "-lic")).filter(|at| *at <= 2)).and_then(|at| w.get(at + 1)) {
                    texts.push_back((or, inner.clone()));
                }
                // (`x=$(git log)` is that command.)
                if w.first().is_none_or(|head| matches!(head.as_str(), "echo" | "printf" | "for")) {
                    texts.extend(simple.inner.iter().map(|inner| (or, inner.clone())));
                }
            }
            found.extend(does_what(part).map(|act| (or, act)));
        }
    }
    (found, starts.unwrap_or_default())
}

/// As much of a command as is read: up to the end of a line.
fn beginning(command: &str) -> &str {
    if command.len() <= LONGEST {
        return command;
    }
    let read = &command[..command.floor_char_boundary(LONGEST)];
    read.rfind('\n').map_or("", |end| &read[..end])
}

/// What several commands joined by pipes do: what the first does or what another does with it, as
/// most only shape what it printed.
fn does_what(part: &Part) -> Option<Act> {
    let acts = part.piped.iter().enumerate().filter(|(at, next)| *at == 0 || next.body.is_some() || !filters(next)).filter_map(|(_, simple)| one(simple, part));
    let mut act = acts.reduce(|a, b| if rank(&b) >= rank(&a) { b } else { a })?;
    // (What's looked at goes into a file: that's what it's for, but where it's only a scratch one.)
    if act.kind == Kind::Looks
        && let Some(to) = part.piped.iter().find_map(|each| each.to.as_deref())
        && !["/tmp/", "/private/", "/var/", "$"].iter().any(|scratch| to.starts_with(scratch))
    {
        act = about("Writing", &[to])?;
    }
    Some(if part.loops { of_several(act) } else { act })
}

/// What's done to one file after another.
fn of_several(act: Act) -> Act {
    let act = if act.fixed == "a file" { Act { fixed: "files", ..act } } else { act };
    if act.object == "a file" { Act { object: "files".into(), reads: Vec::new(), ..act } } else { act }
}

fn filters(command: &Simple) -> bool {
    let Some(first) = command.words.first() else { return true };
    match base(first) {
        "sed" => !command.words.iter().any(|word| word.starts_with("-i") || word.starts_with("--in-place")),
        head => matches!(
            head,
            "head" | "tail" | "uniq" | "wc" | "cut" | "tr" | "column" | "nl" | "less" | "more" | "cat" | "grep" | "egrep" | "fgrep" | "rg" | "jq" | "tee" | "fold" | "sort" | "awk"
                | "gawk" | "strings" | "rev" | "tac" | "paste" | "xxd" | "hexdump" | "od" | "base64" | "shasum" | "md5" | "sha256sum" | "comm" | "join" | "read" | "expand" | "fmt" | "iconv"
        ),
    }
}

/// What a command stands in, by the word that opened it.
#[derive(Clone, Copy, PartialEq)]
enum Block {
    Until,
    Each,
    Case,
    Bracket,
    Other,
}

/// The parts of a command as they're found.
#[derive(Default)]
struct Parts {
    all: Vec<Part>,
    piped: Vec<Simple>,
    simple: Simple,
    or: bool,
    within: Vec<Block>,
    /// Nothing after this runs.
    over: bool,
}

impl Parts {
    /// Whether what's next is a command's first word.
    fn begins(&self) -> bool {
        self.simple.words.iter().all(|word| OPENS.contains(&word.as_str()))
    }

    /// One command is whole: without the words that only say when or how often it runs.
    fn command(&mut self) {
        let mut simple = std::mem::take(&mut self.simple);
        while let Some(first) = simple.words.first() {
            match first.as_str() {
                "if" => self.within.push(Block::Other),
                "{" => self.within.push(Block::Other),
                "while" | "until" => self.within.push(Block::Until),
                "then" | "else" | "elif" | "do" | "!" => {}
                "fi" | "done" | "esac" | "}" => {
                    self.within.pop();
                }
                "for" | "select" => {
                    self.within.push(Block::Each);
                    simple.words.truncate(1);
                    break;
                }
                "case" => {
                    self.within.push(Block::Case);
                    return;
                }
                "function" => return,
                _ => break,
            }
            simple.words.remove(0);
        }
        if !simple.words.is_empty() {
            self.piped.push(simple);
        }
    }

    /// The commands so far are whole, as `;`, a new line, `&&` or `||` says.
    fn ends(&mut self) {
        self.command();
        let piped = std::mem::take(&mut self.piped);
        let Some(first) = piped.first() else { return };
        self.over |= matches!(first.words[0].as_str(), "exit" | "return") && self.within.is_empty() && !self.or;
        let has = |block: Block| self.within.contains(&block);
        self.all.push(Part { piped, or: self.or, loops: has(Block::Until) || has(Block::Each), polls: has(Block::Until) });
        self.or = false;
    }
}

const OPENS: &[&str] = &["if", "then", "else", "elif", "while", "until", "do", "{", "!"];

/// Splits a command where the shell does, and says whether all of it is left running. What can't be
/// read, as a quote that never closes, ends it: what stood before is all that's known.
fn split(text: &str, bodies: &mut [String]) -> (Vec<Part>, bool) {
    let c: Vec<char> = text.chars().collect();
    let mut parts = Parts::default();
    let left = walk(&c, bodies, &mut parts).unwrap_or_default();
    let alone = left && parts.all.len() == 1 && text.trim_end().ends_with('&');
    (parts.all, alone)
}

/// Whether any of it is left running; none where it ends in something that can't be read.
fn walk(c: &[char], bodies: &mut [String], parts: &mut Parts) -> Option<bool> {
    let at = |i: usize| c.get(i).copied();
    let text = |from: usize, to: usize| c[from..to].iter().collect::<String>();
    let mut word = None::<String>;
    let (mut left, mut into, mut errors, mut i) = (false, None::<bool>, false, 0);
    while !parts.over {
        let x = at(i);
        let next = at(i + 1);
        // (A pipe goes on over the end of its line.)
        if x == Some('\n') && word.is_none() && parts.simple.words.is_empty() && !parts.piped.is_empty() {
            i += 1;
            continue;
        }
        if x.is_none_or(|x| x.is_whitespace() || "|&;<>)".contains(x)) {
            // (`2>`: the number is no word.)
            let numbers = matches!(x, Some('<' | '>')) && word.as_ref().is_some_and(|word| word.len() == 1 && word.starts_with(|c: char| c.is_ascii_digit()));
            errors = numbers && word.as_deref() == Some("2");
            if let Some(word) = word.take().filter(|_| !numbers) {
                match into.take() {
                    Some(true) if !word.starts_with("/dev/") => parts.simple.to = Some(word),
                    Some(_) => {}
                    None => parts.simple.words.push(word),
                }
            }
        }
        match x {
            None => {
                parts.ends();
                return Some(left);
            }
            Some('\n') => parts.ends(),
            Some(';') => {
                parts.ends();
                i += usize::from(matches!(next, Some(';' | '&')));
            }
            Some('|') if next == Some('|') => {
                parts.ends();
                parts.or = true;
                i += 1;
            }
            Some('|') => {
                parts.command();
                i += usize::from(next == Some('&'));
            }
            Some('&') if next == Some('&') => {
                parts.ends();
                i += 1;
            }
            Some('&') if next == Some('>') => {}
            Some('&') => {
                left = true;
                parts.ends();
            }
            Some('\\') => {
                // (A Windows path's own: nobody escapes a letter.)
                if next.is_some_and(|next| next.is_alphanumeric()) {
                    word.get_or_insert_default().push('\\');
                } else if next != Some('\n') {
                    word.get_or_insert_default().extend(next);
                    i += 1;
                } else {
                    i += 1;
                }
            }
            Some('\'') => {
                let word = word.get_or_insert_default();
                i += 1;
                while at(i)? != '\'' {
                    word.extend(at(i));
                    i += 1;
                }
            }
            Some('"') => {
                let word = word.get_or_insert_default();
                i += 1;
                loop {
                    match (at(i)?, at(i + 1)) {
                        ('"', _) => break,
                        ('\\', Some(next)) if "\"\\$`".contains(next) => {
                            word.push(next);
                            i += 1;
                        }
                        ('$', Some('(')) => {
                            word.push_str("$()");
                            let end = closes(c, i + 1)?;
                            parts.simple.inner.push(text(i + 2, end));
                            i = end;
                        }
                        ('`', _) => {
                            word.push_str("$()");
                            let end = (i + 1..c.len()).find(|at| c[*at] == '`')?;
                            parts.simple.inner.push(text(i + 1, end));
                            i = end;
                        }
                        (x, _) => word.push(x),
                    }
                    i += 1;
                }
            }
            Some('$') if next == Some('(') => {
                word.get_or_insert_default().push_str("$()");
                let end = closes(c, i + 1)?;
                parts.simple.inner.push(text(i + 2, end));
                i = end;
            }
            Some('$') if next == Some('{') => {
                word.get_or_insert_default().push_str("${}");
                i = (i + 1..c.len()).find(|at| c[*at] == '}')?;
            }
            Some('`') => {
                word.get_or_insert_default().push_str("$()");
                let end = (i + 1..c.len()).find(|at| c[*at] == '`')?;
                parts.simple.inner.push(text(i + 1, end));
                i = end;
            }
            // (`[[ a && b ]]` and `((…))` only look at a value.)
            Some('[') if word.is_none() && next == Some('[') && parts.begins() => {
                parts.simple.words.push("[[".into());
                i = (i + 2..c.len()).find(|at| c[*at] == ']' && c.get(at + 1) == Some(&']'))? + 1;
            }
            Some('(') if word.is_none() && next == Some('(') && (parts.begins() || parts.simple.words == ["for"]) => {
                parts.simple.words.push("((".into());
                i = closes(c, i)?;
            }
            // (A list: `a=(1 2)`.)
            Some('(') if word.as_ref().is_some_and(|word| word.ends_with('=')) => i = closes(c, i)?,
            // (A function's name: what it does is read where it's written.)
            Some('(') if word.is_some() || !parts.begins() => {
                let end = (i + 1..c.len()).find(|at| !c[*at].is_whitespace()).filter(|at| c[*at] == ')')?;
                (word, parts.simple) = (None, Simple::default());
                i = end;
            }
            Some('(') => {
                parts.command();
                parts.within.push(Block::Bracket);
            }
            Some(')') => match parts.within.last() {
                Some(Block::Bracket) => {
                    parts.ends();
                    parts.within.pop();
                }
                // (Which value this is for: no command.)
                Some(Block::Case) => (parts.simple, parts.piped) = Default::default(),
                _ if parts.simple.words.first().is_some_and(|word| word == "case") => {
                    parts.command();
                }
                _ => return None,
            },
            Some('#') if word.is_none() => {
                while at(i + 1).is_some_and(|x| x != '\n') {
                    i += 1;
                }
            }
            Some('<') if next == Some('<') && at(i + 2) == Some('=') => {
                let digits: String = c[i + 3..].iter().take_while(|x| x.is_ascii_digit()).take(4).collect();
                parts.simple.body = Some(digits.parse().ok().and_then(|at: usize| bodies.get_mut(at)).map(std::mem::take).unwrap_or_default());
                i += 2 + digits.len();
            }
            Some('<') if next == Some('<') && at(i + 2) == Some('<') => {
                parts.simple.body = Some(String::new());
                into = Some(false);
                i += 2;
            }
            Some('<' | '>') if next == Some('(') => {
                word = Some("$()".into());
                let end = closes(c, i + 1)?;
                parts.simple.inner.push(text(i + 2, end));
                i = end;
            }
            Some('<') if matches!(next, Some('<' | '&')) => return None,
            Some('<') => into = Some(false),
            Some('>') => {
                i += usize::from(matches!(next, Some('>' | '|')));
                if at(i + 1) == Some('&') {
                    i += 1;
                    while at(i + 1).is_some_and(|x| x.is_ascii_digit() || x == '-') {
                        i += 1;
                    }
                } else {
                    into = Some(!errors);
                }
            }
            Some(x) if x.is_whitespace() => {}
            Some(x) => word.get_or_insert_default().push(x),
        }
        i += 1;
    }
    Some(left)
}

/// Past the bracket that closes the one at `from`.
fn closes(c: &[char], from: usize) -> Option<usize> {
    let (mut deep, mut i, mut quote) = (0usize, from, None);
    loop {
        let x = *c.get(i)?;
        match (quote, x) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => i += 1,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(x),
            (None, '(') => deep += 1,
            (None, ')') if deep == 1 => return Some(i),
            (None, ')') => deep -= 1,
            _ => {}
        }
        i += 1;
    }
}

/// The command with the text of each `<<EOF` taken out and `<<=n` in its place. (One that never ends
/// goes on to the end.)
fn here_documents(command: &str) -> (String, Vec<String>) {
    let (mut out, mut bodies) = (Vec::new(), Vec::new());
    let mut lines = command.split('\n');
    while let Some(line) = lines.next() {
        let found = names::HERE.captures(line).filter(|_| !line.contains("<<<"));
        let Some((whole, end)) = found.and_then(|found| Some((found.get(0)?.range(), found.iter().skip(1).flatten().next()?.as_str().to_owned()))) else {
            out.push(line.to_owned());
            continue;
        };
        let body: Vec<&str> = lines.by_ref().take_while(|line| line.trim() != end).collect();
        out.push(format!("{}<<={} {}", &line[..whole.start], bodies.len(), &line[whole.end..]));
        bodies.push(body.join("\n"));
    }
    (out.join("\n"), bodies)
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_shell(head: &str) -> bool {
    matches!(head, "sh" | "bash" | "zsh")
}

/// `NAME=value`, before a command.
fn assigns(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// The command itself, without what only runs it. Every turn takes at least a word away.
fn within(mut w: &[String]) -> Option<&[String]> {
    // (Past a runner's own options: those that stand alone, and those followed by a value.)
    fn past<'a>(w: &'a [String], valued: &[&str]) -> &'a [String] {
        let mut rest = &w[1..];
        while let Some(word) = rest.first().filter(|word| word.starts_with('-') && word.len() > 1) {
            rest = rest.get(1 + usize::from(valued.contains(&word.as_str()))..).unwrap_or_default();
            if word == "--" {
                break;
            }
        }
        rest
    }
    while let Some(first) = w.first() {
        let second = w.get(1).map_or("", String::as_str);
        w = match first.as_str() {
            _ if assigns(first) => &w[1..],
            "command" if second == "-v" || second == "-V" => break,
            "env" if w.len() == 1 => break,
            "xcrun" if second == "simctl" || second.starts_with("--find") || second.starts_with("--show") => break,
            "time" | "command" | "nohup" | "exec" | "builtin" | "caffeinate" | "stdbuf" | "arch" => past(w, &[]),
            "nice" => past(w, &["-n"]),
            "env" => past(w, &["-u", "-C", "-S"]),
            "sudo" => past(w, &["-u", "-g"]),
            "xcrun" => past(w, &["-sdk", "--sdk", "--toolchain"]),
            "npx" | "bunx" | "pnpx" => past(w, &["-p", "--package"]),
            "uv" | "poetry" | "pipenv" if second == "run" => past(&w[1..], &["--with", "--python", "-p", "--project", "--directory"]),
            "bundle" if second == "exec" => &w[2..],
            "npm" | "pnpm" | "yarn" if second == "exec" => past(&w[1..], &["--package"]),
            "timeout" | "gtimeout" => past(w, &["-k", "-s", "--signal", "--kill-after"]).get(1..)?,
            _ => break,
        };
    }
    Some(w)
}

/// What isn't an option, where every option is one of these: `bare` stands alone, `valued` is
/// followed by its value. None where one is unknown, for then no word's place is.
fn form<'a>(w: &'a [String], bare: &[&str], valued: &[&str]) -> Option<Vec<&'a str>> {
    let mut found = Vec::new();
    let mut words = w.iter().map(String::as_str);
    while let Some(word) = words.next() {
        let short = |c: char| format!("-{c}");
        let has = |of: &[&str], flag: &str| of.contains(&flag);
        if word == "--" {
            found.extend(words);
            break;
        } else if !word.starts_with('-') || word == "-" {
            found.push(word);
        } else if has(valued, word) {
            words.next()?;
        } else if has(bare, word) || word.split_once('=').is_some_and(|(flag, _)| flag.starts_with("--") && (has(valued, flag) || has(bare, flag))) {
        } else if !word.starts_with("--") && word.chars().skip(1).all(|c| c.is_ascii_digit()) && has(bare, "-1") {
            // (`head -20`.)
        } else if word.starts_with("--") {
            return None;
        } else {
            // Several in one ("-rf", "-am"), or one with its value ("-n5").
            let mut letters = word.chars().skip(1);
            while let Some(letter) = letters.next() {
                if has(valued, &short(letter)) {
                    if letters.next().is_none() {
                        words.next()?;
                    }
                    break;
                } else if !has(bare, &short(letter)) {
                    return None;
                }
            }
        }
    }
    Some(found)
}

/// Whether it's told to do nothing yet, or something else than its name says.
fn only_says(w: &[String]) -> bool {
    w.iter().any(|word| {
        matches!(
            word.as_str(),
            "--help" | "-h" | "help" | "--version" | "-V" | "--dry-run" | "--list" | "--collect-only" | "--listTests" | "--init" | "--delete" | "--abort" | "--print-config" | "--showConfig"
        )
    })
}

fn reading(mut files: Vec<String>) -> Option<Act> {
    files.sort_unstable();
    files.dedup();
    let object = list(files.iter().filter_map(|path| file(path)), files.len());
    let fixed = if files.len() == 1 { "a file" } else { "files" };
    Some(Act { kind: Kind::Looks, reads: files, ..named("Reading", Some(object), fixed)? })
}

/// "Reading a.rs"; "Reading files" where its form isn't known, and so which words are files.
fn look(files: Option<Vec<&str>>) -> Option<Act> {
    match files {
        None => looks("Reading", "files"),
        Some(files) if files.is_empty() => None,
        Some(files) => reading(files.into_iter().map(str::to_owned).collect()),
    }
}

/// What reads as another program does, from its `at`th word on.
fn from(words: Option<Vec<&str>>, at: usize) -> Option<Vec<&str>> {
    words.map(|words| words.get(at..).unwrap_or_default().to_vec())
}

/// "Copying a.rs": the one it's about, where it can be named.
fn about(doing: &'static str, files: &[&str]) -> Option<Act> {
    match files {
        [one] => named(doing, file(one), "files"),
        _ => does(doing, "files"),
    }
}

/// What one command does; none where that isn't known.
fn one(command: &Simple, part: &Part) -> Option<Act> {
    let w = within(&command.words)?;
    let head = w.first().map_or("", |first| base(first));
    // (What it's to do with each of what it's given.)
    let each: Vec<String> = match head {
        "xargs" => {
            let mut rest = &w[1..];
            while let Some(word) = rest.first().filter(|word| word.starts_with('-')) {
                rest = rest.get(1 + usize::from(matches!(word.as_str(), "-n" | "-P" | "-I" | "-L" | "-d" | "-s" | "-J"))..).unwrap_or_default();
            }
            rest.to_vec()
        }
        "find" | "fd" => {
            let given = w.iter().position(|word| matches!(word.as_str(), "-exec" | "-execdir" | "-ok" | "-x" | "-X" | "--exec" | "--exec-batch"));
            given.map(|at| w[at + 1..].iter().take_while(|word| !matches!(word.as_str(), ";" | "+")).cloned().collect()).unwrap_or_default()
        }
        _ => return simple(w, command, part),
    };
    if !each.is_empty() {
        let mut each = each;
        each.retain(|word| word != "{}");
        each.push("$()".into());
        return simple(within(&each)?, &Simple::default(), part).map(of_several);
    }
    simple(w, command, part)
}

fn simple(w: &[String], command: &Simple, part: &Part) -> Option<Act> {
    let Some(first) = w.first() else { return nothing() };
    let rest = &w[1..];
    let sub = rest.first().map_or("", String::as_str);
    if rest.len() == 1 && matches!(sub, "--version" | "-V") {
        return computer();
    }
    if rest.iter().any(|word| word == "--help") {
        return looks("Reading", "a program’s help");
    }
    // (A program of the project's own packages is that program.)
    let head = match first.rsplit_once('/') {
        Some((folder, head)) if folder.ends_with("bin") => head,
        Some(_) => return script(first, rest),
        None => first.as_str(),
    };
    let after = rest.get(1..).unwrap_or_default();
    let body = command.body.as_deref();
    let has = |of: &[&str]| rest.iter().any(|word| of.contains(&word.as_str()));
    match head {
        "echo" | "printf" | "cat" if command.to.is_some() && (head != "cat" || body.is_some() && rest.is_empty()) => {
            named("Writing", command.to.as_deref().and_then(file), "a file")
        }
        "apply_patch" => {
            let files = patched(body?);
            named("Editing", Some(list(files.iter().filter_map(|path| file(path)), files.len())), "files")
        }
        "date" => aside("Checking", "the time"),
        "test" | "[" | "[[" => aside("Looking", FILES),
        "cd" | "pushd" | "popd" | "export" | "unset" | "set" | "true" | "false" | ":" | "echo" | "printf" | "pwd" | "source" | "." | "mkdir" | "exit" | "return" | "break" | "continue" | "shift"
        | "local" | "declare" | "typeset" | "readonly" | "let" | "read" | "trap" | "shopt" | "setopt" | "ulimit" | "umask" | "alias" | "((" | "for" | "basename" | "dirname" | "realpath"
        | "readlink" | "seq" | "expr" | "bc" | "mktemp" | "tput" | "clear" | "disown" | "eval" => nothing(),
        "sleep" => {
            // (Again and again until something is so: nobody knows for how long.)
            if part.polls {
                return does("Waiting", "");
            }
            let (number, unit) = sub.split_at(sub.trim_end_matches(['s', 'm', 'h']).len());
            let seconds = number.parse::<f32>().ok()? * match unit { "m" => 60., "h" => 3600., _ => 1. };
            let seconds = seconds.min(1e6) as u32;
            if seconds < 3 { nothing() } else { named("Waiting", Some(if seconds < 120 { format!("{seconds} s") } else { format!("{} min", seconds / 60) }), "") }
        }
        "wait" => does("Waiting", "for it to finish"),
        "cat" | "nl" | "tac" | "less" | "more" if body.is_none() => look(form(rest, &["-n", "-b", "-e", "-t", "-v", "-A", "-s"], if head == "nl" { &["-b", "-w", "-s", "-v"] } else { &[] })),
        "head" | "tail" => look(form(rest, &["-1", "-q", "-f", "-F"], &["-n", "-c"]).map(|words| words.into_iter().filter(|word| !word.starts_with('+')).collect())),
        "wc" => look(form(rest, &["-l", "-c", "-w", "-m"], &[])),
        "sort" | "uniq" => look(form(rest, &["-u", "-n", "-r", "-c", "-d", "-h", "-f", "-V", "-g"], &["-k", "-t"])),
        "cut" => look(form(rest, &["-s"], &["-d", "-f", "-c", "-b"])),
        "strings" => look(form(rest, &["-a"], &["-n"])),
        "xxd" | "hexdump" | "od" => look(form(rest, &["-C", "-p", "-c"], &["-l", "-s", "-n", "-N"])),
        "shasum" | "md5" | "md5sum" | "sha256sum" | "cksum" => look(form(rest, &["-q", "-r"], &["-a"])),
        "jq" | "yq" => look(from(form(rest, &["-r", "-c", "-e", "-s", "-S", "-n", "-M"], &["--arg", "--argjson"]), 1)),
        "awk" | "gawk" => {
            let words = form(rest, &[], &["-F", "-v"]);
            if words.as_ref().is_none_or(|words| words.first().is_some_and(|script| script.contains("system(") || script.contains("print >") || script.contains(">\""))) { small_script() } else { look(from(words, 1)) }
        }
        "sed" | "gsed" | "perl" if rest.iter().any(|word| word.starts_with("-i") || word.starts_with("--in-place") || head == "perl" && !word.starts_with("--") && word.starts_with('-') && word.contains('i') && word.contains('p')) => {
            // (macOS gives `-i` an ending, which may be empty.)
            let rest: Vec<String> = rest.iter().filter(|word| !word.is_empty() && !word.starts_with("-i") && !word.starts_with("--in-place")).cloned().collect();
            let given = rest.iter().any(|word| word == "-e") && head != "perl";
            let words = if head == "perl" { None } else { from(form(&rest, &["-E", "-r", "-n"], &["-e"]), usize::from(!given)) };
            named("Editing", words.filter(|files| !files.is_empty()).map(|files| list(files.iter().filter_map(|path| file(path)), files.len())), "files")
        }
        "sed" | "gsed" => {
            // (One that also writes a file does more than read.)
            if rest.iter().any(|word| names::WRITES.is_match(word)) {
                return None;
            }
            let given = has(&["-e"]);
            look(from(form(rest, &["-n", "-E", "-r", "-l", "-u"], &["-e", "-f"]), usize::from(!given)))
        }
        "rg" | "grep" | "egrep" | "fgrep" | "zgrep" | "ag" | "ack" => searching(rest),
        "mdfind" | "locate" => looks("Searching", "the files"),
        "diff" | "cmp" | "comm" | "sdiff" => looks("Comparing", "files"),
        "ls" | "tree" | "du" | "stat" | "file" | "eza" | "mdls" => looks("Looking", FILES),
        "find" | "fd" => if has(&["-delete"]) { does("Deleting", "files") } else { looks("Looking", FILES) },
        "df" | "uname" | "sw_vers" | "which" | "whereis" | "type" | "whoami" | "hostname" | "id" | "env" | "printenv" | "sysctl" | "system_profiler" | "nproc" | "free" | "vm_stat" | "locale" | "xcode-select" | "xcrun"
            if !(head == "xcrun" && sub == "simctl") => computer(),
        "xcrun" | "simctl" => does("Using", "the simulator"),
        "command" => computer(),
        "ps" | "uptime" | "pgrep" | "lsof" | "top" | "htop" | "netstat" | "ss" | "jobs" => processes(),
        "launchctl" | "systemctl" if matches!(sub, "list" | "print" | "status" | "is-active") => processes(),
        "kill" if sub == "-0" => processes(),
        "kill" | "pkill" | "killall" => does("Stopping", "a process"),
        "touch" => about("Writing", &form(rest, &[], &["-t", "-r"]).unwrap_or_default()),
        "tee" => about("Writing", &form(rest, &["-a"], &[]).unwrap_or_default()),
        "dd" => does("Copying", "files"),
        "chmod" | "chown" | "xattr" => does("Setting", "permissions"),
        "ln" => does("Linking", "files"),
        "tar" | "bsdtar" => {
            let flags = sub.trim_start_matches('-');
            if sub.starts_with("--") { None } else if flags.contains('t') && !flags.contains(['x', 'c']) { looks("Looking", "into an archive") } else if flags.contains('x') { does("Unpacking", "files") } else { does("Packing", "files") }
        }
        "unzip" if has(&["-l", "-t", "-p", "-Z"]) => looks("Looking", "into an archive"),
        "unzip" | "gunzip" | "unxz" | "unzstd" => does("Unpacking", "files"),
        "zip" | "gzip" | "xz" | "zstd" => does("Packing", "files"),
        "sips" | "identify" | "magick" | "convert" => {
            if head == "identify" || head == "sips" && has(&["-g", "--getProperty"]) && !has(&["-s", "-z", "-Z", "-c", "-r"]) { looks("Looking at", "an image") } else { does("Converting", "an image") }
        }
        "ffprobe" => looks("Looking at", "a recording"),
        "ffmpeg" => does("Converting", "a recording"),
        "screencapture" => does("Taking", "a screenshot"),
        "sqlite3" | "psql" | "mysql" => {
            let writes = |text: &str| text.split(|c: char| !c.is_alphabetic()).any(|word| ["insert", "update", "delete", "create", "drop", "alter", "replace"].iter().any(|each| word.eq_ignore_ascii_case(each)));
            if rest.iter().any(|word| writes(word)) || body.is_some_and(writes) { does("Changing", "a database") } else { looks("Reading", "a database") }
        }
        "otool" | "nm" | "lipo" | "dwarfdump" | "size" | "ldd" => looks("Looking at", "a program"),
        "codesign" if has(&["-s", "--sign"]) => does("Signing", "a program"),
        "codesign" | "spctl" => looks("Looking at", "a program"),
        "plutil" if has(&["-replace", "-insert", "-remove", "-convert"]) => does("Editing", "files"),
        "plutil" => looks("Reading", "files"),
        "defaults" if matches!(sub, "read" | "domains" | "find") => computer(),
        "open" if has(&["-a", "-b"]) => does("Opening", "an app"),
        "open" => match rest.iter().find(|word| word.contains("://")) {
            Some(address) => named("Opening", host(address), "a page"),
            None => about("Opening", &form(rest, &["-g", "-n", "-R", "-W", "-F"], &[]).unwrap_or_default()),
        },
        "ping" | "dig" | "nslookup" | "host" | "nc" | "traceroute" => looks("Checking", "the network"),
        "docker" | "podman" => match sub {
            "ps" | "images" | "logs" | "inspect" | "info" | "stats" => looks("Looking at", "the containers"),
            "build" => does("Building", "a container"),
            "run" | "exec" | "compose" | "start" => does("Running", "a container"),
            _ => None,
        },
        "kubectl" if matches!(sub, "get" | "logs" | "describe") => looks("Checking", "the cluster"),
        "git" => git(rest),
        "gh" => match (sub, after.first().map_or("", String::as_str)) {
            _ if only_says(rest) => None,
            ("pr", "create") => does("Opening", "a pull request"),
            ("run" | "pr", "watch") => does("Waiting", "for GitHub"),
            ("search", _) => looks("Searching", "GitHub"),
            ("repo", "clone") => does("Downloading", "a project"),
            ("release" | "run", "download") => does("Downloading", "files"),
            ("api", _) if !has(&["-X", "--method", "-f", "-F", "--field", "--raw-field", "--input"]) => looks("Checking", "GitHub"),
            ("pr" | "issue" | "run" | "release" | "repo" | "workflow" | "auth" | "label", "view" | "list" | "status" | "checks" | "diff") => looks("Checking", "GitHub"),
            ("api" | "pr" | "issue" | "run" | "release" | "repo" | "workflow" | "label", _) => does("Changing", "something on GitHub"),
            _ => None,
        },
        "curl" => {
            let address: Vec<&String> = rest.iter().filter(|word| ["http://", "https://", "localhost", "127.0.0.1"].iter().any(|start| word.starts_with(start))).collect();
            // (Its address may stand without `https://`, but then which word it is depends on its options.)
            let known = form(
                rest,
                &["-s", "-S", "-L", "-f", "-k", "-i", "-I", "-v", "-#", "-N", "-O", "-J", "--silent", "--show-error", "--location", "--fail", "--head", "--compressed", "--insecure", "--include"],
                &["-H", "-o", "-w", "-m", "-A", "--header", "--output", "--write-out", "--max-time", "--connect-timeout", "--retry"],
            );
            let address = match (address.as_slice(), known.as_deref()) {
                ([one], _) => host(one),
                ([], Some([one])) => host(one),
                _ => None,
            };
            let short = |letter: char, word: &str| word.starts_with('-') && !word.starts_with("--") && word.ends_with(letter);
            let kept = rest.windows(2).any(|pair| (pair[0] == "--output" || short('o', &pair[0])) && pair[1] != "/dev/null" && pair[1] != "-") || has(&["-O", "--remote-name"]) || rest.iter().any(|word| short('O', word));
            if kept {
                return does("Downloading", "a file");
            }
            let sends = has(&["-d", "-X", "-F", "-T", "--request", "--json", "--form", "--upload-file"]) || rest.iter().any(|word| word.starts_with("--data") || word.starts_with("-X"));
            named(if sends { "Calling" } else { "Checking" }, address, "a web address")
        }
        "wget" => does("Downloading", "a file"),
        "ssh" => does("Working", "on another computer"),
        "rm" | "rmdir" | "trash" | "unlink" => about("Deleting", &form(rest, &["-r", "-R", "-f", "-v", "-d"], &[]).unwrap_or_default()),
        "cp" | "mv" | "ditto" => {
            let words = form(rest, &["-r", "-R", "-a", "-p", "-f", "-v", "-n", "-c", "-X"], &[]).unwrap_or_default();
            let from = words.split_last().map_or(&[][..], |(_, from)| from);
            about(if head == "mv" { "Moving" } else { "Copying" }, from)
        }
        "rsync" | "scp" => does("Copying", "files"),
        _ if is_shell(head) => match (sub, after) {
            ("-n", [_]) => checks(),
            ("", _) if body.is_some() => small_script(),
            ("-s", _) if body.is_some() => small_script(),
            ("-c" | "-lc" | "-ic" | "-lic", _) => nothing(),
            _ => {
                let at = rest.iter().position(|word| !word.starts_with('-'))?;
                script(&rest[at], &rest[at + 1..])
            }
        },
        "python" | "python3" | "node" | "bun" | "deno" | "ruby" | "perl" | "php" | "lua" | "tsx" | "ts-node" | "osascript" | "swift" if let Some(act) = language(head, rest, body) => Some(act),
        _ if head.starts_with("python3.") => language("python3", rest, body),
        _ if only_says(rest) => None,
        "npm" | "pnpm" | "yarn" | "bun" => packages(head, rest),
        "cargo" => {
            let rest = if sub.starts_with('+') { after } else { rest };
            match rest.first()?.as_str() {
                // (It's only made ready to run.)
                "test" | "t" | "nextest" | "bench" if has(&["--no-run"]) => builds(),
                "test" | "t" | "nextest" => tests(),
                "bench" => does("Running", "the benchmarks"),
                "build" | "b" | "doc" | "rustc" => builds(),
                "check" | "c" | "clippy" => checks(),
                "fmt" if rest.iter().any(|word| word == "--check") => checks(),
                "fmt" | "fix" => tidies(),
                "run" | "r" => does("Running", "the project"),
                "add" | "install" => installs(&rest[1..], &["--dev", "--locked"], &["--features", "-F", "--version", "--path", "--git", "-p"]),
                "update" | "fetch" | "vendor" => does("Installing", "packages"),
                "tree" | "metadata" | "search" | "info" | "pkgid" => looks("Looking", "at the packages"),
                "clean" => does("Deleting", "files"),
                _ => None,
            }
        }
        "rustc" | "swiftc" | "clang" | "clang++" | "gcc" | "g++" | "cc" | "javac" | "tauri" => does("Building", "a program"),
        "pip" | "pip3" | "brew" | "gem" | "apt" | "apt-get" if sub == "install" => installs(after, &["-U", "-q", "-y", "--upgrade", "--quiet", "--cask"], &["-r", "-e", "-i", "--index-url"]),
        "pip" | "pip3" | "brew" | "gem" if matches!(sub, "list" | "show" | "info" | "freeze" | "search" | "outdated" | "--prefix") => looks("Looking", "at the packages"),
        "uv" if sub == "sync" => installs(&[], &[], &[]),
        "uv" if sub == "add" => installs(after, &["--dev"], &[]),
        "uv" if sub == "pip" && after.first().is_some_and(|word| word == "install") => installs(&after[1..], &["-U", "-q", "--upgrade"], &["-r", "-e"]),
        "rustup" if matches!(sub, "show" | "which") => computer(),
        "rustup" => does("Installing", "packages"),
        "pytest" | "jest" | "vitest" | "rspec" | "phpunit" | "mocha" | "ctest" => tests(),
        "playwright" if sub == "install" => does("Installing", "packages"),
        "playwright" | "go" | "swift" | "gradle" | "mvn" | "dotnet" if sub == "test" => tests(),
        "go" | "swift" | "gradle" | "vite" | "next" | "dotnet" | "webpack" | "esbuild" if sub == "build" || matches!(head, "webpack" | "esbuild") => builds(),
        "vite" | "next" if matches!(sub, "" | "dev" | "start" | "preview" | "serve") => server(),
        "go" if sub == "vet" => checks(),
        "go" if sub == "run" => does("Running", "the project"),
        "swift" if sub == "package" => looks("Looking", "at the packages"),
        "cmake" | "ninja" | "xcodegen" => builds(),
        "make" => match form(rest, &["-s", "-B", "-k", "-j"], &["-C", "-f", "-j"]).as_deref() {
            Some([] | ["all" | "build"]) => builds(),
            Some(["test" | "tests"]) => tests(),
            Some(["lint" | "check"]) => checks(),
            _ => does("Running", "make"),
        },
        "xcodebuild" if has(&["test", "test-without-building"]) => tests(),
        "xcodebuild" if rest.iter().any(|word| matches!(word.as_str(), "-list" | "-version" | "-showsdks" | "-showBuildSettings" | "-showdestinations")) => looks("Looking at", "the project"),
        "xcodebuild" => builds(),
        "tsc" | "eslint" | "shellcheck" | "mypy" | "pyright" | "swiftlint" | "oxlint" | "flake8" | "pylint" | "yamllint" | "actionlint" => checks(),
        "ruff" | "biome" if matches!(sub, "check" | "lint") => checks(),
        "ruff" | "biome" if sub == "format" => tidies(),
        "prettier" | "black" | "rustfmt" | "swiftformat" | "gofmt" => {
            if rest.iter().any(|word| matches!(word.as_str(), "--check" | "-c" | "-l" | "--lint" | "-d")) { checks() } else { tidies() }
        }
        _ => None,
    }
}

fn searching(rest: &[String]) -> Option<Act> {
    if rest.iter().any(|word| word == "--files") {
        return looks("Looking", FILES);
    }
    // (Never what for, nor any word of it: which is the one searched for depends on its options.)
    let away = rest.iter().any(|word| word.starts_with(['/', '~']));
    looks("Searching", if away { "the files" } else { "the code" })
}

fn installs(rest: &[String], bare: &[&str], valued: &[&str]) -> Option<Act> {
    let given = form(rest, bare, valued).unwrap_or_default();
    let names: Vec<String> = given.iter().filter(|name| names::package(name)).map(|name| (*name).to_owned()).collect();
    let all = !names.is_empty() && names.len() == given.len();
    named("Installing", all.then(|| list(names, given.len())), "packages")
}

/// Running a script by its path.
fn script(path: &str, rest: &[String]) -> Option<Act> {
    match base(path) {
        _ if only_says(rest) => None,
        "gradlew" | "mvnw" => match rest {
            [one] if one == "test" => tests(),
            [one] if one == "build" => builds(),
            _ => None,
        },
        _ if names::is_script(path) => named("Running", file(path), "a script"),
        _ => None,
    }
}

/// A language's own command: its tests, a script given in the command, or a file it runs.
fn language(head: &str, mut rest: &[String], body: Option<&str>) -> Option<Act> {
    loop {
        let sub = rest.first().map_or("", String::as_str);
        let after = rest.get(1..).unwrap_or_default();
        return match (head, sub) {
            ("swift", _) => names::is_script(sub).then(|| named("Running", file(sub), "a script")).flatten(),
            (_, "" | "-") => body.and_then(|_| small_script()),
            ("python" | "python3", "-c") | ("node" | "bun" | "ruby" | "perl" | "osascript" | "lua" | "tsx", "-e") | ("node" | "bun", "-p" | "--eval" | "--print" | "-pe") | ("php", "-r") => small_script(),
            ("perl", _) if sub.starts_with('-') && sub.ends_with('e') => small_script(),
            ("python" | "python3", "-m") => match after.first()?.as_str() {
                _ if only_says(after) => None,
                "pytest" | "unittest" => tests(),
                "http.server" => server(),
                "json.tool" => look(from(form(after, &["--no-ensure-ascii"], &["--indent"]), 1)),
                "py_compile" | "compileall" | "mypy" | "ruff" | "flake8" | "pylint" => checks(),
                "black" => tidies(),
                "venv" => does("Setting up", "Python"),
                "pip" if after.get(1).is_some_and(|word| word == "install") => installs(&after[2..], &["-U", "-q", "--upgrade", "--quiet"], &["-r", "-e", "-i"]),
                _ => None,
            },
            ("node", "--test") | ("bun" | "deno", "test") if !only_says(after) => tests(),
            ("node" | "ruby" | "php", "--check" | "-c" | "-l") => checks(),
            ("deno" | "bun", "run") => after.first().filter(|path| names::is_script(path)).and_then(|path| script(path, &after[1..])),
            ("deno", "check" | "lint") => checks(),
            // (Its own options, before the file.)
            ("python" | "python3", "-u" | "-B" | "-I" | "-s" | "-E" | "-q" | "-O" | "-S") | ("tsx", "watch") => {
                rest = after;
                continue;
            }
            ("python" | "python3", "-W" | "-X") | ("node" | "tsx", "--import" | "-r" | "--require" | "--loader" | "--env-file") => {
                rest = after.get(1..).unwrap_or_default();
                continue;
            }
            ("node" | "tsx" | "deno" | "bun", _) if sub.starts_with("--") && !only_says(&rest[..1]) => {
                rest = after;
                continue;
            }
            _ => script(sub, after),
        };
    }
}

/// npm and its like: the scripts every project means the same by.
fn packages(head: &str, rest: &[String]) -> Option<Act> {
    let mut rest = rest;
    while let Some(first) = rest.first().filter(|word| word.starts_with('-')) {
        let skip = match first.as_str() {
            "--prefix" | "-C" | "--dir" | "--filter" | "-F" | "--cwd" | "--workspace" => 2,
            "-w" => 1 + usize::from(head == "npm"),
            "-s" | "--silent" | "-r" | "--recursive" => 1,
            _ if first.contains('=') => 1,
            _ => return None,
        };
        rest = rest.get(skip..)?;
    }
    let sub = rest.first()?.as_str();
    let script = match sub {
        "i" | "install" | "ci" | "add" => {
            let bare = ["-D", "-d", "-g", "-E", "-W", "--save-dev", "--save-exact", "--dev", "--global", "--silent", "--no-audit", "--no-fund", "--frozen-lockfile", "--legacy-peer-deps", "--prefer-offline"];
            return installs(&rest[1..], &bare, &[]);
        }
        "run" => rest.get(1)?.as_str(),
        "test" | "t" => "test",
        "ls" | "list" | "outdated" | "view" | "info" | "audit" | "why" | "explain" | "root" | "prefix" | "config" | "pm" => return looks("Looking", "at the packages"),
        "uninstall" | "remove" | "rm" => return does("Removing", "packages"),
        "update" | "up" => return does("Installing", "packages"),
        _ if head != "npm" => sub,
        _ => return None,
    };
    match script.split(':').next()? {
        "test" | "tests" => tests(),
        // (`build:docs` is a part of it.)
        "build" if script == "build" => builds(),
        "lint" | "check" | "typecheck" | "type-check" | "tsc" => checks(),
        "format" | "fmt" => tidies(),
        "dev" | "start" | "serve" | "preview" => server(),
        _ if sub == "run" => named("Running", (names::word(script) && !sensitive(script)).then(|| format!("the script {script}")), "a script"),
        _ => None,
    }
}

fn git(mut rest: &[String]) -> Option<Act> {
    while let Some(first) = rest.first().filter(|word| word.starts_with('-')) {
        let skip = match first.as_str() {
            "-C" | "-c" => 2,
            "--no-pager" | "--no-optional-locks" | "-P" | "--literal-pathspecs" => 1,
            _ if first.starts_with("--git-dir=") || first.starts_with("--work-tree=") => 1,
            _ => return None,
        };
        rest = rest.get(skip..)?;
    }
    let (sub, rest) = rest.split_first()?;
    let has = |of: &[&str]| rest.iter().any(|word| of.contains(&word.as_str()));
    let first = rest.first().map_or("", String::as_str);
    let at = |what: &'static str| looks("Looking at", what);
    match sub.as_str() {
        "push" if has(&["--delete", "-d"]) || rest.iter().any(|word| word.starts_with(':')) => return does("Deleting", "a branch"),
        "merge" | "rebase" | "cherry-pick" | "am" | "revert" if has(&["--abort", "--quit"]) => return does("Undoing", "a merge"),
        "tag" if first.is_empty() || has(&["-l", "--list", "--points-at", "--contains", "--sort"]) => return at("the versions"),
        "commit" | "add" | "push" | "apply" if has(&["--dry-run", "--check", "--stat", "--numstat"]) => return at("the changes"),
        "config" if has(&["-l", "--list", "--get", "--get-all", "--get-regexp"]) || rest.iter().filter(|word| !word.starts_with('-')).count() < 2 => return at("the repository"),
        _ => {}
    }
    if only_says(rest) || rest.iter().any(|word| word.starts_with("--output=")) {
        return None;
    }
    match sub.as_str() {
        "status" | "diff" | "diff-tree" | "diff-index" | "diff-files" | "range-diff" | "cherry" => at("the changes"),
        "show" if rest.iter().any(|word| word.contains(':')) => at("an earlier version"),
        "show" => at("the changes"),
        "log" | "blame" | "shortlog" | "reflog" | "whatchanged" => at("the history"),
        "bisect" => looks("Searching", "the history"),
        "rev-parse" | "ls-files" | "ls-tree" | "ls-remote" | "merge-base" | "describe" | "rev-list" | "cat-file" | "show-ref" | "for-each-ref" | "symbolic-ref" | "name-rev" | "check-ignore" | "check-attr" | "hash-object"
        | "count-objects" | "var" | "fsck" | "merge-tree" | "verify-commit" => at("the repository"),
        "branch" => {
            let bare = ["-a", "-r", "-v", "-l", "--all", "--show-current", "--list", "--merged", "--no-merged"];
            let lists = first.is_empty() || has(&["--contains", "--list", "--merged", "--no-merged", "--points-at"]) || form(rest, &bare, &["--format", "--sort"]).is_some_and(|words| words.is_empty());
            if lists { at("the branches") } else { does("Changing", "the branches") }
        }
        "remote" if rest.iter().all(|word| word == "-v") || matches!(first, "get-url" | "show") => at("the repository"),
        "remote" | "config" | "update-ref" | "update-index" => does("Changing", "the repository"),
        "worktree" | "stash" if first == "list" || first == "show" => at("the repository"),
        "worktree" => does(if first == "add" { "Making" } else { "Removing" }, "a working copy"),
        "stash" => does(if matches!(first, "pop" | "apply") { "Bringing back" } else { "Setting aside" }, "the changes"),
        "grep" => searching(rest),
        "add" => does("Staging", "the changes"),
        "commit" => does("Committing", "the changes"),
        "push" => does("Pushing", "the changes"),
        "pull" | "fetch" => does("Getting", "the latest changes"),
        "submodule" => does("Getting", "the latest changes"),
        "merge" | "cherry-pick" => does("Merging", "changes"),
        "rebase" => does("Rebasing", "the changes"),
        "revert" => does("Undoing", "a change"),
        "reset" => does("Undoing", "changes"),
        "apply" | "am" => does("Applying", "a patch"),
        "tag" => does("Tagging", "a version"),
        "clone" => does("Downloading", "a project"),
        "init" => does("Setting up", "a repository"),
        "restore" => does("Restoring", "files"),
        // (`git checkout -- a.rs`, or a file's own name.)
        "checkout" if has(&["--", "--theirs", "--ours"]) || names::is_script(first) => does("Restoring", "files"),
        "checkout" | "switch" => does("Switching", "branches"),
        "rm" | "clean" => does("Deleting", "files"),
        "mv" => does("Moving", "files"),
        "gc" | "prune" | "repack" => does("Tidying", "the repository"),
        "archive" | "bundle" => does("Packing", "files"),
        _ => None,
    }
}

/// The files a patch names.
pub(super) fn patched(patch: &str) -> Vec<&str> {
    patch.lines().filter_map(|line| ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|mark| line.strip_prefix(mark))).map(str::trim).collect()
}
