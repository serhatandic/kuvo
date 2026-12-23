//! What a shell command does, said only where that's known: the program, its form and the place of
//! the name in it are all on this list. Anything else is "Running a command". Of several commands
//! in one, only what holds for the whole is said. Nothing here calls itself.

use super::names::{self, file, host, list, script_file};
use super::{End, Exits, Words};

/// One command of a line: its words, where its output goes, and whether a text is given to it.
#[derive(Debug, Default)]
struct Simple {
    words: Vec<String>,
    to: Option<String>,
    body: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Join {
    /// `;` or a new line: it runs whatever came of the one before.
    Then,
    And,
    Or,
}

/// Commands joined by pipes, and how they follow those before.
type Piped = (Join, Vec<Simple>);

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
    did: &'static str,
    object: String,
    /// What's said once it ended and nobody knows how that went: none where its past says it worked.
    ended: Option<(&'static str, String)>,
    /// The files it reads.
    reads: Vec<String>,
    /// Its exit code 1 is an answer: nothing found, or they differ.
    answers: bool,
}

/// One whose past says it worked.
fn does(doing: &'static str, did: &'static str, object: impl Into<String>) -> Option<Act> {
    Some(Act { kind: Kind::Does, doing, did, object: object.into(), ended: None, reads: Vec::new(), answers: false })
}

/// One whose past says only that it ended.
fn runs(doing: &'static str, did: &'static str, object: impl Into<String>) -> Option<Act> {
    let object = object.into();
    Some(Act { ended: Some((did, object.clone())), ..does(doing, did, object)? })
}

fn looks(doing: &'static str, did: &'static str, object: impl Into<String>) -> Option<Act> {
    Some(Act { kind: Kind::Looks, ..runs(doing, did, object)? })
}

fn nothing() -> Option<Act> {
    Some(Act { kind: Kind::Nothing, ..does("", "", "")? })
}

fn tests() -> Option<Act> {
    runs("Running", "Ran", "the tests")
}

fn checks() -> Option<Act> {
    runs("Checking", "Checked", "the code")
}

fn builds() -> Option<Act> {
    Some(Act { ended: Some(("Ran", "the build".into())), ..does("Building", "Built", "the project")? })
}

fn tidies() -> Option<Act> {
    does("Tidying", "Tidied", "the code")
}

fn small_script() -> Option<Act> {
    runs("Running", "Ran", "a small script")
}

fn server() -> Option<Act> {
    runs("Running", "Ran", "a local server")
}

const FILES: &str = "through the files";
const SEVERAL: &str = "several commands";

/// The words of a whole command, and what its exit code will say of them.
pub(super) fn words(command: &str) -> Words {
    let Some(line) = Line::read(command) else { return Words { exits: Some(Exits::unread()), ..Words::command() } };
    if line.left == Some(true) {
        let exits = Exits { zero: End::Left, one: None, named: true };
        return Words { exits: Some(exits), ..Words::new("Starting", "Started", "a command in the background") };
    }
    let acts = line.acts.as_deref().unwrap_or_default();
    let mut exits = line.exits(acts);
    let Some(mut act) = line.whole() else { return Words { exits: Some(exits), ..Words::command() } };
    if exits.zero == End::Over {
        // (What's true of whichever of them ran. A `cd` that failed was one of several, too.)
        let looked = act.kind == Kind::Looks && (0..acts.len()).any(|at| acts[at].kind == Kind::Looks && line.begins(at));
        if looked && !act.reads.is_empty() {
            act.ended = Some(("Looked", FILES.into()));
        }
        if looked || act.object == SEVERAL {
            exits.zero = End::Ended(looked);
        }
    }
    let mut words = Words::new(act.doing, act.did, act.object);
    words.ended = act.ended.map(|(verb, object)| (verb.into(), object));
    if !act.reads.is_empty() {
        words = words.of(act.reads);
    }
    Words { exits: Some(exits), ..words }
}

/// What the exit code of `command` says of all of it, for words that are about all of it.
pub(super) fn exits(command: &str) -> Exits {
    Line::read(command).map_or(Exits::unread(), |line| match line.left {
        Some(true) => Exits { zero: End::Left, one: None, named: true },
        _ => line.exits(line.acts.as_deref().unwrap_or_default()),
    })
}

/// A command as it was understood.
struct Line {
    pipes: Vec<Piped>,
    /// What each of `pipes` does; none where any of it isn't known.
    acts: Option<Vec<Act>>,
    /// Whether it leaves something running: all of it, or a part.
    left: Option<bool>,
    /// `set -e` and `set -o pipefail`, before anything else.
    strict: bool,
    pipefail: bool,
}

impl Line {
    fn read(command: &str) -> Option<Self> {
        let mut command = command.to_owned();
        // (`bash -lc '…'` around all of it. Each time what's left is shorter.)
        let (pipes, left) = loop {
            let (pipes, left) = split(&command)?;
            match pipes.as_slice() {
                [(_, one)] if left.is_none() && one.len() == 1 && one[0].body.is_none() => match one[0].words.as_slice() {
                    [shell, flag, inner] if is_shell(base(shell)) && matches!(flag.as_str(), "-c" | "-lc" | "-ic" | "-lic") => command = inner.clone(),
                    _ => break (pipes, left),
                },
                _ => break (pipes, left),
            }
        };
        let sets = |on: &dyn Fn(&str) -> bool| {
            pipes.first().is_some_and(|(_, first)| first[0].words[0] == "set" && first[0].words.iter().skip(1).any(|word| on(word)))
        };
        let strict = sets(&|word| word.starts_with('-') && word.contains('e'));
        let pipefail = sets(&|word| word == "pipefail");
        let acts = pipes.iter().map(|(join, piped)| does_what(*join, piped)).collect();
        Some(Self { pipes, acts, left, strict, pipefail })
    }

    /// What holds for all of it, from its start to its end.
    fn whole(&self) -> Option<Act> {
        if self.left.is_some() {
            return None;
        }
        let real: Vec<&Act> = self.acts.as_ref()?.iter().filter(|act| act.kind != Kind::Nothing).collect();
        match real.as_slice() {
            [] => None,
            [one] => Some((*one).clone()),
            // (Staging is a part of committing.)
            [add, commit] if add.doing == "Staging" && commit.doing == "Committing" => Some((*commit).clone()),
            [first, rest @ ..] if rest.iter().all(|act| (act.doing, &act.object) == (first.doing, &first.object)) => Some((*first).clone()),
            all if all.iter().all(|act| !act.reads.is_empty()) => reading(all.iter().flat_map(|act| act.reads.clone()).collect()),
            all if all.iter().all(|act| !act.reads.is_empty() || matches!(act.doing, "Searching" | "Comparing") || act.object == FILES) => looks("Looking", "Looked", FILES),
            all if all.iter().all(|act| act.kind == Kind::Looks) => looks("Looking", "Looked", "around"),
            _ => runs("Running", "Ran", SEVERAL),
        }
    }

    /// Whether the one at `at` runs whatever came of those before.
    fn begins(&self, at: usize) -> bool {
        at == 0 || self.pipes[at].0 == Join::Then && !self.strict
    }

    /// What its exit code says of what it does.
    fn exits(&self, acts: &[Act]) -> Exits {
        let begins = |at: usize| self.begins(at);
        let last = (0..self.pipes.len()).rev().find(|at| begins(*at)).unwrap_or(0);
        // (Where any of them isn't known, any may be what matters.)
        let real: Vec<usize> = (0..self.pipes.len()).filter(|at| acts.get(*at).is_none_or(|act| act.kind != Kind::Nothing)).collect();
        // Whether another command's end stands for this one's.
        let hidden = |at: usize| self.pipes[at].1.len() > 1 && !self.pipefail;
        // (`… || true`: a good end says nothing then.)
        let excused = |at: usize| self.pipes[at + 1..].iter().take_while(|(join, _)| *join != Join::Then).any(|(join, _)| *join == Join::Or);
        let looks = real.iter().all(|at| acts.get(*at).is_some_and(|act| act.kind == Kind::Looks));
        let zero = if real.iter().all(|at| *at >= last && !hidden(*at) && !excused(*at)) {
            End::Did
        } else if real.iter().all(|at| *at >= last && !excused(*at) || begins(*at)) {
            End::Ended(looks)
        } else {
            End::Over
        };
        let end = real.last().copied().filter(|at| *at >= last).unwrap_or(self.pipes.len() - 1);
        let answers = match self.pipes[end].1.as_slice() {
            [_] => acts.get(end).is_some_and(|act| act.answers),
            [.., filter] => matches!(base(&filter.words[0]), "grep" | "egrep" | "fgrep" | "rg"),
            [] => false,
        };
        // (Where something before it had to go well too, either may be what ended it so.)
        let alone = !(self.pipefail && self.pipes[end].1.len() > 1) && real.iter().all(|at| begins(*at));
        let one = answers.then_some(if alone { End::Ended(looks) } else { End::Unsure });
        let named = real.iter().all(|at| *at >= last && !hidden(*at));
        Exits { zero: if self.left.is_some() { End::Unsure } else { zero }, one, named }
    }
}

/// What several commands joined by pipes do: what the first does, as the others only shape what it
/// printed.
fn does_what(join: Join, piped: &[Simple]) -> Option<Act> {
    let first = piped.first()?;
    if !piped[1..].iter().all(|next| next.body.is_none() && filters(next)) {
        return None;
    }
    if matches!(first.words[0].as_str(), "exit" | "return") {
        return if join == Join::Or { nothing() } else { None };
    }
    // (What's looked at goes into a file: that's what it's for.)
    let act = match piped.iter().find_map(|each| each.to.as_deref()) {
        Some(to) => one(first).and_then(|act| if act.kind == Kind::Looks { about("Writing", "Wrote", &[to]) } else { Some(act) }),
        None => one(first),
    };
    // (What runs only if something else didn't may never have run.)
    act.filter(|act| join != Join::Or || act.kind == Kind::Nothing)
}

fn filters(command: &Simple) -> bool {
    match base(&command.words[0]) {
        "sed" => !command.words.iter().any(|word| word.starts_with("-i") || word.starts_with("--in-place")),
        "sort" => !command.words.iter().any(|word| word.starts_with("-o") || word.starts_with("--output")),
        "awk" => !command.words.iter().any(|word| word.contains("system") || word.contains(">\"") || word.contains("> \"")),
        head => matches!(
            head,
            "head" | "tail" | "uniq" | "wc" | "cut" | "tr" | "column" | "nl" | "less" | "more" | "cat" | "grep" | "egrep" | "fgrep" | "rg" | "jq" | "tee" | "fold"
        ),
    }
}

/// Splits a command where the shell does. None for what this doesn't read: a loop, a condition,
/// brackets, a quote that never closes.
fn split(command: &str) -> Option<(Vec<Piped>, Option<bool>)> {
    let (text, mut bodies) = here_documents(command)?;
    let c: Vec<char> = text.chars().collect();
    let at = |i: usize| c.get(i).copied();
    let (mut all, mut piped): (Vec<Piped>, Vec<Simple>) = (Vec::new(), Vec::new());
    let (mut simple, mut word, mut join) = (Simple::default(), None::<String>, Join::Then);
    let (mut left, mut into, mut errors, mut i) = (None, None::<bool>, false, 0);
    loop {
        let x = at(i);
        let next = at(i + 1);
        // (A pipe goes on over the end of its line.)
        if x == Some('\n') && word.is_none() && simple.words.is_empty() && !piped.is_empty() {
            i += 1;
            continue;
        }
        if x.is_none_or(|x| x.is_whitespace() || "|&;<>".contains(x)) {
            // (`2>`: the number is no word.)
            let numbers = matches!(x, Some('<' | '>')) && word.as_ref().is_some_and(|word| word.len() == 1 && word.starts_with(|c: char| c.is_ascii_digit()));
            errors = numbers && word.as_deref() == Some("2");
            if let Some(word) = word.take().filter(|_| !numbers) {
                match into.take() {
                    Some(true) if !word.starts_with("/dev/") => simple.to = Some(word),
                    Some(_) => {}
                    None => simple.words.push(word),
                }
            }
        }
        let ends = match x {
            None | Some('\n') => Some(Join::Then),
            Some(';') if next != Some(';') => Some(Join::Then),
            Some('|' | '&') if next == x => {
                i += 1;
                Some(if x == Some('|') { Join::Or } else { Join::And })
            }
            Some('|') => {
                i += usize::from(next == Some('&'));
                None
            }
            Some('&') if next != Some('>') => {
                left = Some(false);
                Some(Join::Then)
            }
            _ => None,
        };
        if ends.is_some() || x == Some('|') {
            if into.is_some() {
                return None;
            }
            let done = std::mem::take(&mut simple);
            if !done.words.is_empty() {
                if KEYWORDS.contains(&done.words[0].as_str()) {
                    return None;
                }
                piped.push(done);
            } else if done.to.is_some() || done.body.is_some() || !piped.is_empty() || matches!(x, Some('|' | '&')) {
                return None;
            }
            if let Some(then) = ends {
                if !piped.is_empty() {
                    all.push((join, std::mem::take(&mut piped)));
                    join = then;
                } else if then != Join::Then {
                    return None;
                }
            }
        }
        match x {
            None => break,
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
                            i = closes(&c, i + 1)?;
                        }
                        ('`', _) => return None,
                        (x, _) => word.push(x),
                    }
                    i += 1;
                }
            }
            Some('$') if next == Some('(') => {
                word.get_or_insert_default().push_str("$()");
                i = closes(&c, i + 1)?;
            }
            Some('`' | '(' | ')') => return None,
            Some(';') if next == Some(';') => return None,
            Some('#') if word.is_none() => {
                while at(i + 1).is_some_and(|x| x != '\n') {
                    i += 1;
                }
            }
            Some('<') if next == Some('<') && at(i + 2) == Some('=') => {
                simple.body = Some(std::mem::take(bodies.get_mut(at(i + 3)?.to_digit(10)? as usize)?));
                i += 3;
            }
            Some('<') if matches!(next, Some('<' | '(' | '&')) => return None,
            Some('<') => into = Some(false),
            Some('&') if next == Some('>') => {}
            Some('>') => {
                if next == Some('(') {
                    return None;
                }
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
            Some(x) if x.is_whitespace() || "|&;".contains(x) => {}
            Some(x) => word.get_or_insert_default().push(x),
        }
        i += 1;
    }
    let alone = all.len() == 1 && text.trim_end().ends_with('&');
    Some((all, left.map(|_| alone))).filter(|(all, _)| !all.is_empty())
}

const KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "select", "function", "{", "}", "!", "[[", "eval", "coproc",
];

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

/// The command with the text of each `<<EOF` taken out and `<<=n` in its place. None where one
/// never ends, or there are more than ten.
fn here_documents(command: &str) -> Option<(String, Vec<String>)> {
    let (mut out, mut bodies) = (Vec::new(), Vec::new());
    let mut lines = command.split('\n');
    while let Some(line) = lines.next() {
        let found = names::HERE.captures(line).filter(|_| !line.contains("<<<"));
        let Some((whole, end)) = found.and_then(|found| Some((found.get(0)?.range(), found.iter().skip(1).flatten().next()?.as_str().to_owned()))) else {
            out.push(line.to_owned());
            continue;
        };
        let mut body = Vec::new();
        loop {
            match lines.next()? {
                line if line.trim() == end => break,
                line => body.push(line),
            }
        }
        if bodies.len() == 10 {
            return None;
        }
        out.push(format!("{}<<={} {}", &line[..whole.start], bodies.len(), &line[whole.end..]));
        bodies.push(body.join("\n"));
    }
    Some((out.join("\n"), bodies))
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
    while let Some(first) = w.first() {
        let second = w.get(1).map_or("", String::as_str);
        let skip = match first.as_str() {
            _ if assigns(first) => 1,
            "command" if second == "-v" => break,
            "time" | "nice" | "caffeinate" | "sudo" | "command" | "env" => 1,
            "npx" | "bunx" | "pnpx" => 1 + usize::from(matches!(second, "-y" | "--yes")),
            "uv" if second == "run" => 2,
            "npm" | "pnpm" | "yarn" if second == "exec" => 2 + usize::from(w.get(2).is_some_and(|word| word == "--")),
            "timeout" | "gtimeout" if !second.is_empty() && second.trim_end_matches(['s', 'm', 'h']).chars().all(|c| c.is_ascii_digit()) => 2,
            _ => break,
        };
        w = w.get(skip..)?;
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
            "--help" | "-h" | "help" | "--version" | "-V" | "--dry-run" | "--no-run" | "--list" | "--collect-only" | "--listTests" | "--init" | "--delete" | "--abort" | "--print-config" | "--showConfig"
        )
    })
}

fn reading(mut files: Vec<String>) -> Option<Act> {
    files.sort_unstable();
    files.dedup();
    let object = list(files.iter().filter_map(|path| file(path)), files.len());
    Some(Act { ended: Some(("Looked at", object.clone())), reads: files, ..looks("Reading", "Read", object)? })
}

fn look(files: Vec<&str>) -> Option<Act> {
    if files.is_empty() { None } else { reading(files.into_iter().map(str::to_owned).collect()) }
}

/// "Copying a.rs": the one it's about, where it can be named.
fn about(doing: &'static str, did: &'static str, files: &[&str]) -> Option<Act> {
    match files {
        [] => None,
        [one] => does(doing, did, file(one).unwrap_or_else(|| "files".into())),
        _ => does(doing, did, "files"),
    }
}

/// What one command does; none where that isn't known.
fn one(command: &Simple) -> Option<Act> {
    let w = within(&command.words)?;
    let Some(first) = w.first() else { return nothing() };
    // (A program of the project's own packages is that program.)
    let head = match first.rsplit_once('/') {
        Some((folder, head)) if folder.ends_with("bin") => head,
        Some(_) => return script(first, &w[1..]),
        None => first.as_str(),
    };
    let rest = &w[1..];
    let sub = rest.first().map_or("", String::as_str);
    let after = rest.get(1..).unwrap_or_default();
    let body = command.body.as_deref();
    match head {
        "echo" | "printf" | "cat" if command.to.is_some() && (head != "cat" || body.is_some() && rest.is_empty()) => {
            does("Writing", "Wrote", command.to.as_deref().and_then(file).unwrap_or_else(|| "a file".into()))
        }
        "apply_patch" => {
            let files = patched(body?);
            does("Editing", "Edited", list(files.iter().filter_map(|path| file(path)), files.len()))
        }
        "cd" | "pushd" | "popd" | "export" | "unset" | "set" | "true" | ":" | "echo" | "printf" | "pwd" | "date" | "source" | "." | "mkdir" => nothing(),
        "sleep" => {
            let seconds: u32 = sub.trim_end_matches('s').parse().ok()?;
            if seconds < 3 { nothing() } else { runs("Waiting", "Waited", if seconds < 120 { format!("{seconds} s") } else { format!("{} min", seconds / 60) }) }
        }
        "cat" | "nl" if body.is_none() => look(form(rest, &["-n", "-b", "-e", "-t", "-v", "-A", "-s"], &[])?),
        "head" | "tail" => look(form(rest, &["-1", "-q"], &["-n", "-c"])?.into_iter().filter(|word| !word.starts_with('+')).collect()),
        "wc" => look(form(rest, &["-l", "-c", "-w", "-m"], &[])?),
        "sed" if sub.starts_with("-i") => {
            // (macOS gives `-i` an ending, which may be empty.)
            let rest = if after.first().is_some_and(String::is_empty) { &after[1..] } else { after };
            let words = form(rest, &["-E", "-r", "-n"], &["-e"])?;
            let files = if rest.iter().any(|word| word == "-e") { &words[..] } else { words.get(1..)? };
            does("Editing", "Edited", if files.is_empty() { return None } else { list(files.iter().filter_map(|path| file(path)), files.len()) })
        }
        "sed" => {
            let words = form(rest, &["-n", "-E"], &[])?;
            look(words.get(1..).filter(|_| names::PRINTS.is_match(words[0]))?.to_vec())
        }
        "rg" | "grep" | "egrep" | "fgrep" => Some(Act { answers: true, ..searching(rest)? }),
        "diff" | "cmp" => Some(Act { answers: true, ..looks("Comparing", "Compared", "files")? }),
        "ls" | "tree" | "du" | "stat" | "file" => looks("Looking", "Looked", FILES),
        "find" | "fd" => {
            let acts = rest.iter().any(|word| ["-delete", "-exec", "-ok", "-fprint", "-fls", "-x", "-X", "--exec"].iter().any(|flag| word.starts_with(flag)));
            if acts { None } else { looks("Looking", "Looked", FILES) }
        }
        "df" | "uname" | "sw_vers" | "which" | "whoami" | "hostname" => looks("Checking", "Checked", "this computer"),
        "command" if sub == "-v" => looks("Checking", "Checked", "this computer"),
        "ps" | "uptime" => looks("Checking", "Checked", "what’s running"),
        "pgrep" | "lsof" => Some(Act { answers: true, ..looks("Checking", "Checked", "what’s running")? }),
        "git" => git(rest),
        "gh" => match (sub, after.first().map_or("", String::as_str)) {
            _ if only_says(rest) => None,
            ("pr", "create") => does("Opening", "Opened", "a pull request"),
            ("pr" | "issue" | "run" | "release", "view" | "list" | "status" | "checks" | "diff") => looks("Checking", "Checked", "GitHub"),
            _ => None,
        },
        "curl" => {
            let words = form(
                rest,
                &["-s", "-S", "-L", "-f", "-k", "-i", "-I", "-v", "-#", "--silent", "--show-error", "--location", "--fail", "--head", "--compressed"],
                &["-H", "-o", "-w", "-m", "-A", "--header", "--output", "--write-out", "--max-time", "--connect-timeout", "--retry"],
            )?;
            let [address] = words.as_slice() else { return None };
            // (Kept in a file, it's a download.)
            if rest.windows(2).any(|pair| (pair[0] == "--output" || pair[0].starts_with('-') && !pair[0].starts_with("--") && pair[0].ends_with('o')) && pair[1] != "/dev/null") {
                return None;
            }
            runs("Checking", "Checked", host(address).unwrap_or_else(|| "a web address".into()))
        }
        "ssh" => runs("Working", "Worked", "on another computer"),
        "rm" => about("Deleting", "Deleted", &form(rest, &["-r", "-R", "-f", "-v"], &[])?),
        "cp" | "mv" => {
            let words = form(rest, &["-r", "-R", "-a", "-p", "-f", "-v"], &[])?;
            let (_, from) = words.split_last()?;
            if head == "cp" { about("Copying", "Copied", from) } else { about("Moving", "Moved", from) }
        }
        _ if is_shell(head) => match (sub, after) {
            ("-n", [_]) => checks(),
            ("", _) if body.is_some() => small_script(),
            ("-c" | "-lc", _) => small_script(),
            _ if !sub.starts_with('-') && !sub.is_empty() => script(sub, after),
            _ => None,
        },
        "python" | "python3" | "node" | "bun" | "deno" | "ruby" | "perl" | "tsx" | "ts-node" | "osascript" if let Some(act) = language(head, sub, after, body) => Some(act),
        _ if only_says(rest) => None,
        "npm" | "pnpm" | "yarn" | "bun" => packages(head, rest),
        "cargo" => {
            let rest = if sub.starts_with('+') { after } else { rest };
            match rest.first()?.as_str() {
                "test" | "t" | "nextest" => tests(),
                "build" | "b" => builds(),
                "check" | "c" | "clippy" => checks(),
                "fmt" if rest.iter().any(|word| word == "--check") => checks(),
                "fmt" => tidies(),
                "run" | "r" => runs("Running", "Ran", "the project"),
                "add" | "install" => installs(&rest[1..], &["--dev", "--locked"], &["--features", "-F", "--version", "--path", "--git", "-p"]),
                "tree" | "metadata" => looks("Looking", "Looked", "at the packages"),
                _ => None,
            }
        }
        "pip" | "pip3" | "brew" | "gem" if sub == "install" => installs(after, &["-U", "-q", "--upgrade", "--quiet", "--cask"], &["-r", "-e", "-i", "--index-url"]),
        "uv" if sub == "sync" => installs(&[], &[], &[]),
        "uv" if sub == "add" => installs(after, &["--dev"], &[]),
        "pytest" | "jest" | "vitest" | "rspec" | "phpunit" => tests(),
        "playwright" | "go" | "swift" | "gradle" | "mvn" if sub == "test" => tests(),
        "go" | "swift" | "gradle" | "vite" | "next" if sub == "build" => builds(),
        "go" if sub == "vet" => checks(),
        "make" => match form(rest, &["-s", "-B", "-k", "-j"], &["-C", "-f"])?.as_slice() {
            [] | ["all" | "build"] => builds(),
            ["test" | "tests"] => tests(),
            ["lint" | "check"] => checks(),
            _ => None,
        },
        "xcodebuild" => match form(rest, &["-quiet"], &["-scheme", "-project", "-workspace", "-destination", "-configuration", "-derivedDataPath", "-sdk"])?.as_slice() {
            ["test"] => tests(),
            [] | ["build"] => builds(),
            _ => None,
        },
        "tsc" | "eslint" | "shellcheck" | "mypy" | "swiftlint" | "oxlint" => checks(),
        "ruff" | "biome" if matches!(sub, "check" | "lint") => checks(),
        "prettier" | "black" | "rustfmt" | "swiftformat" | "gofmt" => {
            if rest.iter().any(|word| matches!(word.as_str(), "--check" | "-c" | "-l" | "--lint" | "-d")) {
                checks()
            } else if matches!(head, "black" | "rustfmt" | "swiftformat") || rest.iter().any(|word| matches!(word.as_str(), "--write" | "-w")) {
                tidies()
            } else {
                None
            }
        }
        _ => None,
    }
}

fn searching(rest: &[String]) -> Option<Act> {
    if rest.iter().any(|word| word == "--files") {
        return looks("Looking", "Looked", FILES);
    }
    let bare = [
        "-n", "-i", "-l", "-L", "-c", "-w", "-v", "-F", "-S", "-s", "-o", "-u", "-H", "-h", "-N", "-a", "-U", "-P", "-q", "-r", "-R", "-E", "-x", "-I", "--hidden", "--no-ignore", "--no-heading",
        "--line-number", "--ignore-case", "--files-with-matches", "--count", "--fixed-strings", "--recursive", "--include", "--exclude", "--exclude-dir", "--color", "--multiline",
    ];
    let valued = ["-g", "-t", "-T", "-A", "-B", "-C", "-m", "-M", "-j", "--glob", "--iglob", "--type", "--sort", "--max-count", "--max-depth", "--context", "--max-columns"];
    // (A pattern given by an option isn't in the first word's place, and isn't shown.)
    let what = form(rest, &bare, &valued).and_then(|words| names::searched(words.first()?));
    looks("Searching", "Searched", what.map_or_else(|| "the files".into(), |what| format!("for {what}")))
}

fn installs(rest: &[String], bare: &[&str], valued: &[&str]) -> Option<Act> {
    let named = form(rest, bare, valued).unwrap_or_default();
    let names: Vec<String> = named.iter().filter(|name| names::package(name)).map(|name| (*name).to_owned()).collect();
    does("Installing", "Installed", if names.is_empty() || names.len() < named.len() { "packages".into() } else { list(names, named.len()) })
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
        _ => runs("Running", "Ran", script_file(path)?),
    }
}

/// A language's own command: its tests, a script given in the command, or a file it runs.
fn language(head: &str, sub: &str, after: &[String], body: Option<&str>) -> Option<Act> {
    match (head, sub) {
        (_, "" | "-") => body.and_then(|_| small_script()),
        ("python" | "python3", "-c") | ("node" | "bun" | "ruby" | "perl" | "osascript", "-e") | ("node", "-p" | "--eval") => small_script(),
        ("python" | "python3", "-m") => match after.first()?.as_str() {
            _ if only_says(after) => None,
            "pytest" | "unittest" => tests(),
            "http.server" => server(),
            "pip" if after.get(1).is_some_and(|word| word == "install") => installs(&after[2..], &["-U", "-q", "--upgrade", "--quiet"], &["-r", "-e", "-i"]),
            _ => None,
        },
        ("node", "--test") | ("bun" | "deno", "test") if !only_says(after) => tests(),
        ("node", "--check") => checks(),
        ("deno" | "bun", "run") => script(after.first()?, &after[1..]),
        _ => script(sub, after),
    }
}

/// npm and its like: the scripts every project means the same by.
fn packages(head: &str, rest: &[String]) -> Option<Act> {
    let mut rest = rest;
    while let Some(first) = rest.first().filter(|word| word.starts_with('-')) {
        let skip = match first.as_str() {
            "--prefix" | "-C" | "--dir" | "--filter" | "-F" | "--cwd" => 2,
            "-s" | "--silent" | "-r" | "-w" => 1,
            _ => return None,
        };
        rest = rest.get(skip..)?;
    }
    let sub = rest.first()?.as_str();
    let named = match sub {
        "i" | "install" | "ci" | "add" => {
            let bare = ["-D", "-d", "-g", "-E", "-W", "--save-dev", "--save-exact", "--dev", "--global", "--silent", "--no-audit", "--no-fund", "--frozen-lockfile", "--legacy-peer-deps", "--prefer-offline"];
            return installs(&rest[1..], &bare, &[]);
        }
        "run" => rest.get(1)?.as_str(),
        "test" | "t" => "test",
        _ if head != "npm" => sub,
        _ => return None,
    };
    match named.split(':').next()? {
        "test" | "tests" => tests(),
        // (`build:docs` is a part of it.)
        "build" if named == "build" => builds(),
        "lint" | "check" | "typecheck" | "type-check" | "tsc" => checks(),
        "format" | "fmt" => tidies(),
        "dev" | "start" | "serve" | "preview" => server(),
        _ if sub == "run" => runs("Running", "Ran", if names::word(named) { format!("the script {named}") } else { "a script".into() }),
        _ => None,
    }
}

fn git(mut rest: &[String]) -> Option<Act> {
    while let Some(first) = rest.first().filter(|word| word.starts_with('-')) {
        let skip = match first.as_str() {
            "-C" | "-c" => 2,
            "--no-pager" | "--no-optional-locks" => 1,
            _ => return None,
        };
        rest = rest.get(skip..)?;
    }
    let (sub, rest) = rest.split_first()?;
    if only_says(rest) || rest.iter().any(|word| word.starts_with("--output")) {
        return None;
    }
    let at = |what: &str| looks("Looking at", "Looked at", what);
    match sub.as_str() {
        "status" | "diff" => at("the changes"),
        "show" if rest.iter().any(|word| word.contains(':')) => at("an earlier version"),
        "show" => at("the changes"),
        "log" | "blame" | "shortlog" => at("the history"),
        "rev-parse" | "ls-files" | "ls-tree" | "merge-base" | "describe" | "rev-list" | "cat-file" => at("the repository"),
        "branch" if form(rest, &["-a", "-r", "-v", "--all", "--show-current"], &[])?.is_empty() => at("the branches"),
        "remote" if rest.iter().all(|word| word == "-v") => at("the repository"),
        "worktree" | "stash" if rest.first().is_some_and(|word| word == "list") => at("the repository"),
        "grep" => Some(Act { answers: true, ..searching(rest)? }),
        "add" => form(rest, &["-A", "-u", "-f", "-v", "--all"], &[]).and_then(|_| does("Staging", "Staged", "the changes")),
        "commit" => {
            let bare = ["-a", "-q", "-s", "-v", "--all", "--quiet", "--no-verify", "--amend", "--no-edit", "--signoff"];
            form(rest, &bare, &["-m", "-F", "--message", "--file", "--author", "--date"]).and_then(|_| does("Committing", "Committed", "the changes"))
        }
        "push" => {
            let words = form(rest, &["-u", "-q", "-f", "--set-upstream", "--quiet", "--force", "--force-with-lease", "--no-verify", "--follow-tags"], &[])?;
            if words.iter().any(|word| word.starts_with(':')) { None } else { does("Pushing", "Pushed", "the changes") }
        }
        "pull" | "fetch" => {
            form(rest, &["-q", "-p", "-a", "--all", "--prune", "--tags", "--quiet", "--rebase", "--ff-only", "--no-rebase"], &["--depth"]).and_then(|_| does("Getting", "Got", "the latest changes"))
        }
        "merge" => form(rest, &["-q", "--no-ff", "--ff-only", "--no-edit"], &["-m"]).and_then(|_| does("Merging", "Merged", "changes")),
        "clone" => form(rest, &["-q", "--recursive", "--single-branch"], &["--depth", "-b", "--branch"]).and_then(|_| does("Downloading", "Downloaded", "a project")),
        "switch" => form(rest, &["-q"], &["-c"]).and_then(|_| does("Switching", "Switched", "branches")),
        "checkout" if rest.len() == 2 && rest[0] == "-b" => does("Switching", "Switched", "branches"),
        _ => None,
    }
}

/// The files a patch names.
pub(super) fn patched(patch: &str) -> Vec<&str> {
    patch.lines().filter_map(|line| ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|mark| line.strip_prefix(mark))).map(str::trim).collect()
}
