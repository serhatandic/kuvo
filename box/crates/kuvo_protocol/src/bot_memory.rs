//! A bot's notes as its page shows them, worked out from their files: the name and the summary each
//! one goes by, its words without the header agents keep on top of it, and what a save makes of
//! them when the bot changed the same note meanwhile.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What a bot reads every time; its other notes are in `memory/`.
pub const INDEX: &str = "MEMORY.md";
/// About two lines of a note's row.
const GIST: usize = 220;
/// How much of the notes' texts one answer carries; the rest is asked for next.
const TEXTS: usize = 256 * 1024;

/// A note's file as it's there now: its text, and when it was last written (ms).
#[derive(Clone, Debug, Default)]
pub struct Now {
    pub text: String,
    pub changed: Option<f64>,
}

/// Which notes' texts to send along with the list.
#[derive(Clone, Debug, PartialEq)]
pub enum Texts {
    All,
    Of(Vec<String>),
}

/// A change to one note, as `PUT kuvo/bots/<id>/memory` gives it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub file: String,
    /// The file it was written from; empty for a note that isn't there any more.
    pub revision: String,
    pub text: String,
    pub summary: Option<String>,
    /// What the note said then, so that a change of the bot's elsewhere in it can be kept too.
    pub base: Option<Base>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Base {
    pub text: String,
    pub summary: Option<String>,
}

/// A note to put in the trash, as `DELETE kuvo/bots/<id>/memory` gives it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removal {
    pub file: String,
    /// The file it was read from.
    pub revision: String,
    /// What it goes by in the trash, chosen by who asks: asking again does nothing more.
    pub id: String,
}

/// An item of the main notes' list that's about one note, and where it was.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Named {
    /// Whole, with its line ends.
    pub item: String,
    /// The line over it (none: it was the first).
    pub under: Option<String>,
    /// The line below it (none: it was the last).
    pub before: Option<String>,
    /// How many lines were over it.
    pub at: usize,
}

/// What a change to a note comes to.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Its file as it's to be written, with what the bot wrote meanwhile in it (`merged`).
    Write { text: String, merged: bool },
    /// It isn't there, and is to be written new.
    Create(String),
    /// The bot changed or removed it meanwhile: what a person needs to pick between the two.
    Ask(Value),
}

/// A bot's notes, answered for.
pub struct Notes<'a> {
    /// Its name.
    pub bot: &'a str,
    /// How much of the main notes it reads each time.
    pub read_each_time: usize,
    /// A text's revision.
    pub revision: fn(&str) -> String,
}

impl Notes<'_> {
    fn row(&self, file: &str, now: &Now, links: &BTreeMap<String, String>) -> Value {
        let mut row = note(&File { file, text: &now.text, changed: now.changed, revision: (self.revision)(&now.text) }, links);
        if file == INDEX && now.text.len() > self.read_each_time {
            row["line"] = json!(format!("Longer than {} reads each time: the end is left out. It will shorten this itself.", self.bot));
        }
        row
    }

    /// Each note's row, unless they're all as they were (`known`), and the texts asked for, as
    /// many as fit. A file that's there and couldn't be read has none; `failed` says what
    /// couldn't be looked at of them all.
    pub fn list(&self, files: &[(String, Option<Now>)], failed: Option<&str>, known: Option<&str>, asked: &Texts) -> Value {
        let now = |file: &str| files.iter().find(|(of, _)| of == file).and_then(|(_, now)| now.as_ref());
        let links = now(INDEX).map(|index| links(&index.text)).unwrap_or_default();
        let mut rows: Vec<Value> = files
            .iter()
            .map(|(file, now)| match now {
                Some(now) => self.row(file, now, &links),
                None => {
                    let mut row = note(&File { file, text: "", changed: None, revision: String::new() }, &links);
                    row["failed"] = json!("Couldn’t read this note. Check that it’s a text file no larger than 1 MB.");
                    row
                }
            })
            .collect();
        in_order(&mut rows);
        let revision = (self.revision)(&json!([rows, failed]).to_string());
        let mut room = TEXTS;
        let mut texts = Vec::new();
        // (In the rows' order, so what's on top is there first.)
        for row in &rows {
            let file = row["file"].as_str().unwrap_or_default();
            if !match asked { Texts::All => true, Texts::Of(files) => files.iter().any(|asked| asked == file) } {
                continue;
            }
            let Some(now) = now(file) else { continue };
            if !texts.is_empty() && now.text.len() > room {
                break;
            }
            room = room.saturating_sub(now.text.len());
            texts.push(json!({ "file": file, "text": Words::of(&now.text).text, "revision": row["revision"] }));
        }
        let mut answer = json!({});
        if known != Some(revision.as_str()) {
            answer["notes"] = json!(rows);
            if let Some(words) = failed {
                answer["failed"] = json!(words);
            }
        }
        answer["revision"] = json!(revision);
        if !texts.is_empty() {
            answer["texts"] = json!(texts);
        }
        answer
    }

    /// What `edit` makes of the note as it's there now (none: it isn't). `index`: the main notes.
    pub fn change(&self, edit: &Edit, now: Option<&Now>, index: Option<&str>) -> Outcome {
        let Some(now) = now else {
            return if edit.revision.is_empty() { Outcome::Create(edit.text.clone()) } else { Outcome::Ask(self.gone()) };
        };
        if (self.revision)(&now.text) == edit.revision {
            return Outcome::Write { text: with_head(&now.text, &edit.text, edit.summary.as_deref()), merged: false };
        }
        let theirs = Words::of(&now.text);
        // (One without a summary of its own now can't take one, and what wasn't sent isn't changed.)
        let as_theirs = |given: &Option<String>| theirs.summary.as_ref().map(|own| given.clone().unwrap_or_else(|| own.clone()));
        let mine = Words { text: edit.text.clone(), summary: as_theirs(&edit.summary) };
        let base = edit.base.as_ref().map(|base| Words { text: base.text.clone(), summary: as_theirs(&base.summary) });
        if let Some(both) = base.and_then(|base| merge(&base, &mine, &theirs)) {
            return Outcome::Write { text: with_head(&now.text, &both.text, both.summary.as_deref()), merged: true };
        }
        let (their_lines, your_lines) = differing(&theirs, &mine);
        Outcome::Ask(json!({
            "message": format!("{} changed this note while you were editing.", self.bot),
            "note": self.row(&edit.file, now, &links(index.unwrap_or_default())), "text": theirs.text,
            "theirs": their_lines, "yours": your_lines,
        }))
    }

    /// The bot removed the note meanwhile.
    pub fn gone(&self) -> Value {
        json!({ "message": format!("{} removed this note while you were editing.", self.bot), "gone": true })
    }

    /// A note as it's there once it's saved.
    pub fn saved(&self, file: &str, now: &Now, index: Option<&str>, merged: bool) -> Value {
        let mut answer = json!({ "note": self.row(file, now, &links(index.unwrap_or_default())), "text": Words::of(&now.text).text });
        if merged {
            answer["merged"] = json!(true);
        }
        answer
    }
}

/// A note's file as it was read.
pub struct File<'a> {
    /// `MEMORY.md`, or `memory/<name>.md`.
    pub file: &'a str,
    pub text: &'a str,
    /// When it was last written (ms), where that's known.
    pub changed: Option<f64>,
    /// Of the whole file, its header too.
    pub revision: String,
}

/// A note's row. `links` are the names the main notes give the others ([`links`]).
pub fn note(file: &File, links: &BTreeMap<String, String>) -> Value {
    let (header, words) = file.text.split_at(head(file.text));
    let summary = summary(header);
    let mut row = json!({ "file": file.file, "title": title(file.file, header, words, links), "revision": file.revision });
    // (Said once: these rows go over the relay.)
    if summary.as_ref().is_none_or(String::is_empty) {
        row["gist"] = json!(gist(words));
    }
    if let Some(summary) = summary {
        row["summary"] = json!(summary);
    }
    if let Some(changed) = file.changed {
        row["changed"] = json!(changed);
    }
    if file.file == INDEX {
        row["always"] = json!(true);
    }
    row
}

/// The main notes first, then the newest change first.
pub fn in_order(notes: &mut [Value]) {
    let at = |note: &Value| note["changed"].as_f64().unwrap_or_default();
    notes.sort_by(|a, b| {
        (b["always"] == true).cmp(&(a["always"] == true)).then(at(b).total_cmp(&at(a))).then_with(|| a["file"].as_str().cmp(&b["file"].as_str()))
    });
}

fn title(file: &str, header: &str, words: &str, links: &BTreeMap<String, String>) -> String {
    if file == INDEX {
        return "Main notes".into();
    }
    let heading = || {
        let line = words.lines().find(|line| !line.trim().is_empty())?;
        let said = line.trim_start_matches('#');
        (line.starts_with('#') && said.starts_with(' ')).then(|| plain(said)).filter(|words| !words.is_empty())
    };
    links.get(file).cloned().or_else(heading).unwrap_or_else(|| {
        let name = field(header, "name").filter(|name| !name.is_empty());
        let name = name.unwrap_or_else(|| file.trim_start_matches("memory/").trim_end_matches(".md").to_owned());
        let words = if name.contains(' ') { name } else { name.replace(['-', '_'], " ") };
        let mut letters = words.chars();
        letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
    })
}

/// The names the main notes give the files they link to: `[How we ship](memory/ship.md)`.
pub fn links(index: &str) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    let mut rest = index;
    while let Some(at) = rest.find("](") {
        let (before, after) = (&rest[..at], &rest[at + 2..]);
        rest = after;
        let Some((target, _)) = after.split_once(')') else { break };
        let Some((_, words)) = before.rsplit_once('[') else { continue };
        let name = target.trim_start_matches("./").trim_start_matches("memory/");
        let words = plain(words);
        if name.ends_with(".md") && !name.contains(['/', '\\', ':']) && !words.is_empty() && !words.ends_with(".md") && !words.contains('\n') {
            names.entry(format!("memory/{name}")).or_insert(words);
        }
    }
    names
}

/// The first thing a note says, in plain words.
fn gist(words: &str) -> String {
    let mut said = String::new();
    let mut fenced = false;
    for line in words.lines().map(str::trim) {
        if line.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if line.is_empty() {
            if said.is_empty() { continue } else { break }
        }
        let heading = line.starts_with('#') && line.trim_start_matches('#').starts_with(' ');
        if heading && !said.is_empty() {
            break;
        }
        if fenced || heading || line.starts_with(['|', '<']) || line.chars().all(|c| matches!(c, '-' | '*' | '_' | '=')) {
            continue;
        }
        let quoted = line.trim_start_matches(['>', ' ']);
        let number = quoted.split_once(['.', ')']).filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let item = ["- ", "* ", "+ "].iter().find_map(|mark| quoted.strip_prefix(mark)).or(number.and_then(|(_, rest)| rest.strip_prefix(' ')));
        let line = plain(item.unwrap_or(quoted));
        if line.is_empty() {
            continue;
        }
        if !said.is_empty() {
            // (List items are sentences of their own.)
            said.push_str(if item.is_some() && !said.ends_with(['.', '!', '?', ':', ';', ',']) { ". " } else { " " });
        }
        said.push_str(&line);
        if said.chars().count() > GIST {
            break;
        }
    }
    if said.chars().count() <= GIST {
        return said;
    }
    let cut: String = said.chars().take(GIST).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(cut, _)| cut);
    format!("{}…", cut.trim_end_matches(['.', ',', ';', ':', ' ']))
}

/// A line's words without their Markdown.
fn plain(line: &str) -> String {
    let mut said = String::new();
    let mut rest = line.trim();
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        rest = match c {
            '*' | '`' => after,
            '~' if after.starts_with('~') => &after[1..],
            '\\' if after.starts_with(|c: char| c.is_ascii_punctuation()) => {
                said.push_str(&after[..1]);
                &after[1..]
            }
            '!' if after.starts_with('[') => after,
            '[' => match after.split_once("](").and_then(|(words, link)| Some((words, link.split_once(')')?.1))) {
                Some((words, after)) if !words.contains(['[', ']']) => {
                    said.push_str(&plain(words));
                    after
                }
                _ => {
                    said.push(c);
                    after
                }
            },
            _ => {
                said.push(c);
                after
            }
        };
    }
    said.trim().to_owned()
}

/// A field of a header that's on one line, as it's written there: its line, and the value on it.
fn line_of<'a>(header: &'a str, name: &str) -> Option<(usize, &'a str)> {
    let mut at = 0;
    for line in header.split_inclusive('\n') {
        if let Some(value) = line.strip_prefix(name).and_then(|rest| rest.strip_prefix(':')) {
            return Some((at + name.len() + 1, value.trim_end()));
        }
        at += line.len();
    }
    None
}

fn field(header: &str, name: &str) -> Option<String> {
    let value = line_of(header, name)?.1.trim();
    if value.starts_with('"') {
        return serde_json::from_str(value).ok();
    }
    if let Some(quoted) = value.strip_prefix('\'') {
        return quoted.strip_suffix('\'').map(|words| words.replace("''", "'"));
    }
    // (One spread over the lines under it isn't on its own.)
    (!value.starts_with(['|', '>', '&', '*', '[', '{'])).then(|| value.to_owned())
}

/// The summary a note's header gives it, where it can be changed in place.
fn summary(header: &str) -> Option<String> {
    let (at, _) = line_of(header, "description")?;
    let under = header[at..].split_once('\n').is_some_and(|(_, under)| under.starts_with([' ', '\t']));
    if under { None } else { field(header, "description") }
}

/// Where a note's own words start: past the invisible UTF-8 mark and past the header agents put
/// on top of a note for themselves ("---", `name: value` lines, "---") with the blank lines under
/// it. Lines between two rules that don't read as a header are words, and stay.
pub fn head(text: &str) -> usize {
    let mark = if text.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let mut lines = text[mark..].split_inclusive('\n');
    if lines.next().is_none_or(|line| line.trim_end() != "---") {
        return mark;
    }
    let mut end = mark + text[mark..].find('\n').map_or(0, |at| at + 1);
    let mut named = false;
    while let Some(line) = lines.next() {
        end += line.len();
        let words = line.trim_end();
        if words == "---" {
            if !named {
                return mark;
            }
            return end + lines.take_while(|line| line.trim().is_empty()).map(str::len).sum::<usize>();
        }
        let key = words.split_once(':').is_some_and(|(key, value)| {
            key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                && (value.is_empty() || value.starts_with([' ', '\t']))
        });
        named |= key;
        let under = named && (words.starts_with([' ', '\t']) || words == "-" || words.starts_with("- "));
        if !(key || under || words.is_empty() || words.starts_with('#')) {
            return mark;
        }
    }
    mark
}

/// `edited` under the head `original` has now, with `summary` in it where it has one. An app that
/// still had the whole file sends the head along; any other never saw it, so it can't have meant
/// to take it away.
pub fn with_head(original: &str, edited: &str, summary: Option<&str>) -> String {
    let (head, body) = original.split_at(head(original));
    let sent = edited.strip_prefix(head).or_else(|| edited.strip_prefix(&head.replace("\r\n", "\n")));
    let edited = sent.or_else(|| edited.strip_prefix('\u{feff}')).unwrap_or(edited).to_owned();
    // A note with a header and nothing under it yet has its line endings only there.
    let edited = if !body.contains('\n') && head.contains("\r\n") && !edited.contains('\r') {
        edited.replace('\n', "\r\n")
    } else {
        restore_endings(body, edited)
    };
    let gap = if head.ends_with("---") && !edited.is_empty() { "\n" } else { "" };
    let mut head = head.to_owned();
    if let Some(words) = summary
        && let Some(old) = self::summary(&head)
        && old != words
        && let Some((at, value)) = line_of(&head, "description")
    {
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        head.replace_range(at..at + value.len(), &format!(" {}", json!(words)));
    }
    format!("{head}{gap}{edited}")
}

// TextField sends LF. For mixed files, keep the endings of the unchanged
// suffix even when lines were inserted or removed before it.
fn restore_endings(original: &str, edited: String) -> String {
    if !original.contains("\r\n") || edited.contains('\r') {
        return edited;
    }
    let lines = original.split_inclusive('\n');
    if lines.clone().all(|line| !line.ends_with('\n') || line.ends_with("\r\n")) {
        return edited.replace('\n', "\r\n");
    }
    let (mut old_end, mut new_end) = (original.len(), edited.len());
    for (old, new) in lines.rev().zip(edited.split_inclusive('\n').rev()) {
        let same_text = old.strip_suffix("\r\n").zip(new.strip_suffix('\n'));
        if old != new && !same_text.is_some_and(|(a, b)| a == b) {
            break;
        }
        old_end -= old.len();
        new_end -= new.len();
    }
    let mut prior = original[..old_end].split_inclusive('\n');
    let mut result = String::with_capacity(edited.len());
    for line in edited[..new_end].split_inclusive('\n') {
        if let Some(text) = line.strip_suffix('\n')
            && prior.next().is_some_and(|s| s.ends_with("\r\n"))
        {
            result.push_str(text);
            result.push_str("\r\n");
        } else {
            result.push_str(line);
        }
    }
    result.push_str(&original[old_end..]);
    result
}

/// A note as someone reads or writes it: its words, and its summary where it has one of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Words {
    pub text: String,
    pub summary: Option<String>,
}

impl Words {
    /// A file's, its line endings as a text field has them.
    pub fn of(file: &str) -> Self {
        let (header, text) = file.split_at(head(file));
        Self { text: text.replace("\r\n", "\n"), summary: summary(header) }
    }
}

/// Both changes in one, when they're in different places: `mine` written from `base` while the bot
/// made it `theirs`. None where they touch, which is for a person to decide.
pub fn merge(base: &Words, mine: &Words, theirs: &Words) -> Option<Words> {
    let summary = match (&base.summary, &mine.summary, &theirs.summary) {
        (_, mine, theirs) if mine == theirs => theirs.clone(),
        (base, mine, theirs) if mine == base => theirs.clone(),
        (base, mine, theirs) if theirs == base => mine.clone(),
        _ => return None,
    };
    let text = if mine.text == theirs.text || mine.text == base.text {
        theirs.text.clone()
    } else if theirs.text == base.text {
        mine.text.clone()
    } else {
        let lines = |text: &str| text.split_inclusive('\n').map(str::to_owned).collect::<Vec<_>>();
        let (old, mine, theirs) = (lines(&base.text), lines(&mine.text), lines(&theirs.text));
        let (a, b) = (apart(&old, &mine), apart(&old, &theirs));
        // (A line nobody touched has to be between them.)
        let (first, second, one, two) = if a.old.end < b.old.start {
            (a, b, &mine, &theirs)
        } else if b.old.end < a.old.start {
            (b, a, &theirs, &mine)
        } else {
            return None;
        };
        [&old[..first.old.start], &one[first.new], &old[first.old.end..second.old.start], &two[second.new], &old[second.old.end..]].concat().concat()
    };
    Some(Words { text, summary })
}

/// The job a person wrote from `base`, over the bot's job as it is `now`: theirs, or both changes in
/// one. `Err`, where they touch: what differs, in the one that's there now and in theirs.
pub fn over_job(base: &str, mine: &str, now: &str) -> Result<String, (String, String)> {
    let words = |text: &str| Words { text: text.replace("\r\n", "\n").trim().to_owned(), summary: None };
    let (base, mine, now) = (words(base), words(mine), words(now));
    merge(&base, &mine, &now).map(|both| both.text).ok_or_else(|| differing(&now, &mine))
}

/// Where two texts differ, from the first line that isn't the same to the last.
struct Apart {
    old: std::ops::Range<usize>,
    new: std::ops::Range<usize>,
}

fn apart<T: AsRef<str>>(old: &[T], new: &[T]) -> Apart {
    let same = |(a, b): &(&T, &T)| a.as_ref() == b.as_ref();
    let start = old.iter().zip(new).take_while(same).count();
    let end = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(same).count();
    Apart { old: start..old.len() - end, new: start..new.len() - end }
}

/// What to show of two versions of a note, side by side: only where they differ, in plain words.
/// Nothing for one that hasn't any words there.
pub fn differing(theirs: &Words, mine: &Words) -> (String, String) {
    if theirs.text == mine.text {
        return (theirs.summary.clone().unwrap_or_default(), mine.summary.clone().unwrap_or_default());
    }
    let (a, b): (Vec<_>, Vec<_>) = (theirs.text.lines().collect(), mine.text.lines().collect());
    let at = apart(&a, &b);
    (gist(&a[at.old].join("\n")), gist(&b[at.new].join("\n")))
}

/// The main notes without the items that are only about `file`, and those. A sentence that
/// mentions it, or an item about another note too, stays: it says more than where the note is.
pub fn without(index: &str, file: &str) -> (String, Vec<Named>) {
    let mut lines: Vec<&str> = index.split_inclusive('\n').collect();
    let mut taken = Vec::new();
    let (mut at, mut fenced) = (0, false);
    while at < lines.len() {
        fenced ^= lines[at].trim_start().starts_with("```");
        let item = if fenced { 0 } else { item_about(&lines[at..], file) };
        if item == 0 {
            at += 1;
            continue;
        }
        let own = lines.drain(at..at + item).collect();
        let line = |at: usize| lines.get(at).map(|line| (*line).to_owned());
        taken.push(Named { item: own, under: at.checked_sub(1).and_then(line), before: line(at), at });
    }
    (lines.concat(), taken)
}

/// The main notes with an item back where it was, or as near as that can be told now (none: it's
/// there).
pub fn with(index: &str, named: &Named) -> Option<String> {
    let mut lines: Vec<String> = index.split_inclusive('\n').map(str::to_owned).collect();
    let first = named.item.lines().next().unwrap_or_default();
    if lines.iter().any(|line| line.trim_end() == first.trim_end()) {
        return None;
    }
    let is = |line: Option<&String>, was: Option<&String>| line.map(|line| line.trim_end()) == was.map(|was| was.trim_end());
    let (under, before) = (named.under.as_ref(), named.before.as_ref());
    let as_it_was = named.at <= lines.len() && is(named.at.checked_sub(1).and_then(|over| lines.get(over)), under) && is(lines.get(named.at), before);
    // An empty line is no neighbor to go by: there are many.
    let says = |line: &&String| !line.trim().is_empty();
    let at = if as_it_was {
        named.at
    } else if let Some(over) = under.filter(says).and_then(|_| lines.iter().rposition(|line| is(Some(line), under))) {
        over + 1
    } else if let Some(below) = before.filter(says).and_then(|_| lines.iter().position(|line| is(Some(line), before))) {
        below
    } else {
        named.at.min(lines.len())
    };
    let end = if index.contains("\r\n") || named.item.contains("\r\n") { "\r\n" } else { "\n" };
    if let Some(over) = at.checked_sub(1).map(|over| &mut lines[over])
        && !over.ends_with('\n')
    {
        over.push_str(end);
    }
    let mut item = named.item.clone();
    if at < lines.len() && !item.ends_with('\n') {
        item.push_str(end);
    }
    lines.insert(at, item);
    Some(lines.concat())
}

/// How many of `lines`, from the first, are a list item that's about `file` alone.
fn item_about(lines: &[&str], file: &str) -> usize {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let own = lines[0].trim_start();
    let words = ["- ", "* ", "+ "].iter().find_map(|mark| own.strip_prefix(mark)).or_else(|| {
        let (number, words) = own.split_once(". ")?;
        (!number.is_empty() && number.bytes().all(|c| c.is_ascii_digit())).then_some(words)
    });
    let Some(words) = words.map(|words| words.trim_start_matches(['*', '_', '`', ' '])) else { return 0 };
    // It starts with the note: a link to it, or its file's name.
    let about = match words.strip_prefix('[') {
        Some(link) => link.split_once("](").and_then(|(_, rest)| rest.split_once(')')).is_some_and(|(target, _)| topic(target).as_deref() == Some(file)),
        None => words.split(['`', '*', ' ', ':', '\r', '\n']).next().and_then(topic).as_deref() == Some(file),
    };
    if !about {
        return 0;
    }
    let more = lines[1..].iter().take_while(|line| !line.trim().is_empty() && indent(line) > indent(lines[0])).count();
    let item = lines[..=more].concat();
    let others = item.split(|c: char| c.is_whitespace() || "()[]`*,;:\"'<>".contains(c)).filter_map(topic).any(|named| named != file);
    if others { 0 } else { more + 1 }
}

/// The note a link in the main notes, or a name in them, leads to.
fn topic(target: &str) -> Option<String> {
    let name = target.trim_start_matches("./").trim_start_matches("memory/");
    (name.ends_with(".md") && name != INDEX && name.len() > 3 && !name.contains(['/', '\\', ':'])).then(|| format!("memory/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "---\nname: releases\ndescription: \"When we ship\"\nmetadata:\n  type: project\n---\n\n";

    fn row(file: &str, text: &str, index: &str) -> Value {
        note(&File { file, text, changed: Some(1.), revision: "r".into() }, &links(index))
    }

    #[test]
    fn a_header_is_only_what_reads_as_one() {
        for (text, words) in [
            (format!("{HEAD}Ship on Friday.\n"), "Ship on Friday.\n"),
            (format!("\u{feff}{HEAD}Ship"), "Ship"),
            (format!("{HEAD}Ship").replace('\n', "\r\n"), "Ship"),
            ("---\ntags:\n- a\n- b\n# why\n\n---\nShip".into(), "Ship"),
            ("---\nname: x\n---".into(), ""),
            ("\u{feff}Ship".into(), "Ship"),
            // Two rules around words, one never closed, and a line that is no field.
            ("---\nShip on Friday.\n---\nMore".into(), "---\nShip on Friday.\n---\nMore"),
            ("---\n\n---\nMore".into(), "---\n\n---\nMore"),
            ("---\nname: x\nShip".into(), "---\nname: x\nShip"),
            ("---\nname: x\nand then we ship\n---\n".into(), "---\nname: x\nand then we ship\n---\n"),
            ("---\nhttps://example.com\n---\n".into(), "---\nhttps://example.com\n---\n"),
            ("# Notes\n---\nname: x\n---\n".into(), "# Notes\n---\nname: x\n---\n"),
            (String::new(), ""),
        ] {
            assert_eq!(&text[head(&text)..], words, "{text:?}");
        }
    }

    #[test]
    fn a_save_keeps_the_header_it_was_never_shown() {
        let with_head = |original: &str, edited: &str| super::with_head(original, edited, None);
        let note = format!("{HEAD}Ship on Friday.\n");
        assert_eq!(with_head(&note, "Ship on Monday.\n"), format!("{HEAD}Ship on Monday.\n"));
        // A draft from before the header was left out has it along, and it isn't doubled.
        assert_eq!(with_head(&note, &format!("{HEAD}Ship on Monday.\n")), format!("{HEAD}Ship on Monday.\n"));
        assert_eq!(with_head(&note, ""), HEAD);
        let windows = |text: &str| text.replace('\n', "\r\n");
        assert_eq!(with_head(&windows(&note), "One\nTwo\n"), windows(&format!("{HEAD}One\nTwo\n")));
        assert_eq!(with_head(&windows(&note), &format!("{HEAD}One\n")), windows(&format!("{HEAD}One\n")));
        assert_eq!(with_head(&windows(HEAD), "One\nTwo\n"), windows(&format!("{HEAD}One\nTwo\n")));
        assert_eq!(with_head("---\nname: x\n---", "Ship"), "---\nname: x\n---\nShip");
        assert_eq!(with_head("\u{feff}A\r\n", "\u{feff}edited\n"), "\u{feff}edited\r\n");
        // What's typed that looks like a header is words of the note's own.
        assert_eq!(with_head(&note, "---\nname: y\n---\nShip"), format!("{HEAD}---\nname: y\n---\nShip"));
        assert_eq!(with_head("Ship", "---\nname: y\n---\nShip"), "---\nname: y\n---\nShip");
    }

    #[test]
    fn a_new_summary_changes_only_its_own_line() {
        let note = format!("{HEAD}Ship on Friday.\n");
        let saved = with_head(&note, "Ship.\n", Some("When we \"ship\":\n Mondays"));
        assert_eq!(saved, "---\nname: releases\ndescription: \"When we \\\"ship\\\": Mondays\"\nmetadata:\n  type: project\n---\n\nShip.\n");
        assert_eq!(Words::of(&saved).summary.as_deref(), Some("When we \"ship\": Mondays"));
        // The same one leaves the line as it was written, and a note without one doesn't get one.
        for text in ["---\ndescription: 'It''s on: Friday'\n---\nShip", "---\r\ndescription: plain\r\n---\r\nShip"] {
            let words = Words::of(text);
            assert_eq!(with_head(text, "Ship", words.summary.as_deref()), text);
        }
        for text in ["---\nname: x\n---\nShip", "---\ndescription: >-\n  On\n  Friday\n---\nShip", "---\ndescription: plain\n  and more\n---\nShip", "Ship"] {
            assert_eq!(Words::of(text).summary, None, "{text:?}");
            assert_eq!(with_head(text, "Ship", Some("New")), text);
        }
    }

    #[test]
    fn a_row_says_what_the_note_is_about() {
        let index = "- [How we **ship**](memory/ship.md): Fridays\n- [memory/keys.md](memory/keys.md)\n- [Docs](https://example.com/a.md) [Broken](memory/a";
        assert_eq!(row("memory/ship.md", "# Shipping\n\nOn Friday.", index)["title"], "How we ship");
        assert_eq!(row("memory/keys.md", "\n# The `keys`\n\nOn Friday.", index)["title"], "The keys");
        assert_eq!(row("memory/going_live-soon.md", "On Friday.", index)["title"], "Going live soon");
        assert_eq!(row("memory/x.md", "---\nname: quiet-hours\n---\nNone.", index)["title"], "Quiet hours");
        let main = row(INDEX, "# Notes", index);
        assert_eq!((&main["title"], &main["gist"], &main["always"]), (&json!("Main notes"), &json!(""), &json!(true)));
        for (text, gist) in [
            ("# Notes\n\nSam likes it *calm*, see [the plan](a.md).\nAsk first.\n\nMore.", "Sam likes it calm, see the plan. Ask first."),
            ("## How\n- Short answers\n- One change at a time.\n1. Ask\n\n## Then", "Short answers. One change at a time. Ask"),
            ("---\n```sh\nmake\n```\n| a | b |\n> Said once", "Said once"),
            ("a_b \\* [x] 2 ~~old~~", "a_b * [x] 2 old"),
        ] {
            assert_eq!(row("memory/a.md", text, "")["gist"], gist, "{text:?}");
        }
        let long = row("memory/a.md", &"Wörter und mehr. ".repeat(40), "");
        let long = long["gist"].as_str().unwrap();
        assert!(long.chars().count() <= GIST + 1 && long.ends_with('…'), "{long}");
        let own = row("memory/a.md", &format!("{HEAD}Ship on Friday."), "");
        assert_eq!((&own["gist"], &own["summary"]), (&Value::Null, &json!("When we ship")));
        let blank = row("memory/a.md", "---\ndescription:\n---\nShip.", "");
        assert_eq!((&blank["gist"], &blank["summary"]), (&json!("Ship."), &json!("")));
    }

    #[test]
    fn the_newest_change_is_first_under_the_main_notes() {
        let mut notes: Vec<_> = [("memory/b.md", Some(1.)), ("memory/a.md", Some(1.)), (INDEX, Some(0.)), ("memory/c.md", None), ("memory/d.md", Some(2.))]
            .into_iter().map(|(file, changed)| note(&File { file, text: "", changed, revision: String::new() }, &BTreeMap::new())).collect();
        in_order(&mut notes);
        assert_eq!(notes.iter().map(|n| n["file"].as_str().unwrap()).collect::<Vec<_>>(), [INDEX, "memory/d.md", "memory/a.md", "memory/b.md", "memory/c.md"]);
    }

    #[test]
    fn two_changes_are_one_only_where_a_line_is_left_between_them() {
        let words = |text: &str| Words { text: text.into(), summary: None };
        let base = words("a\nb\nc\nd\ne\n");
        let merged = |mine: &str, theirs: &str| merge(&base, &words(mine), &words(theirs)).map(|words| words.text);
        for (mine, theirs, both) in [
            ("A\nb\nc\nd\ne\n", "a\nb\nc\nd\nE\n", Some("A\nb\nc\nd\nE\n")),
            ("a\nb\nc\nd\ne\nf\n", "a\nc\nd\ne\n", Some("a\nc\nd\ne\nf\n")),
            ("a\nb\nc\nd\n", "new\na\nb\nc\nd\ne\n", Some("new\na\nb\nc\nd\n")),
            ("a\nB\nc\nd\ne\n", "a\nB\nc\nd\ne\n", Some("a\nB\nc\nd\ne\n")),
            // The same line, the next one, both at the end, and changes around the other's.
            ("a\nB\nc\nd\ne\n", "a\n2\nc\nd\ne\n", None),
            ("a\nB\nc\nd\ne\n", "a\nb\nC\nd\ne\n", None),
            ("a\nb\nc\nd\ne\nmine\n", "a\nb\nc\nd\ne\ntheirs\n", None),
            ("A\nb\nc\nd\nE\n", "a\nb\nC\nd\ne\n", None),
            ("", "a\nb\nc\nd\nE\n", None),
        ] {
            assert_eq!(merged(mine, theirs).as_deref(), both, "{mine:?} {theirs:?}");
            assert_eq!(merged(theirs, mine).as_deref(), both, "{theirs:?} {mine:?}");
        }
        let own = |text: &str, summary: &str| Words { text: text.into(), summary: Some(summary.into()) };
        let (base, both) = (own("a\n", "s"), own("b\n", "t"));
        assert_eq!(merge(&base, &own("a\n", "t"), &own("b\n", "s")), Some(both.clone()));
        assert_eq!(merge(&base, &own("b\n", "s"), &own("a\n", "t")), Some(both));
        assert_eq!(merge(&base, &own("a\n", "t"), &own("a\n", "u")), None);
        assert_eq!(differing(&words("a\n**14** of 32\nc"), &words("a\n19 of 32\nc")), ("14 of 32".into(), "19 of 32".into()));
        assert_eq!(differing(&words("a\n"), &words("a\nb\n")), (String::new(), "b".into()));
    }

    const NOTES: Notes = Notes { bot: "Mira", read_each_time: 60, revision: |text| format!("r-{text}") };

    fn now(text: &str, changed: f64) -> Now {
        Now { text: text.into(), changed: Some(changed) }
    }

    fn files(texts: Value) -> Vec<String> {
        texts.as_array().into_iter().flatten().map(|text| text["file"].as_str().unwrap().to_owned()).collect()
    }

    #[test]
    fn a_list_is_sent_again_only_when_it_changed_and_texts_as_they_fit() {
        let big = "x".repeat(TEXTS / 2 + 1);
        let mut notes = vec![
            (INDEX.to_owned(), Some(now("[Shipping](memory/a.md)", 1.))),
            ("memory/a.md".to_owned(), Some(now(&format!("{HEAD}Friday."), 2.))),
            ("memory/b.md".to_owned(), Some(now(&big, 3.))),
            ("memory/c.md".to_owned(), Some(now(&big, 4.))),
            ("memory/d.md".to_owned(), None),
        ];
        let first = NOTES.list(&notes, None, None, &Texts::Of(Vec::new()));
        assert_eq!(files(first["notes"].clone()), [INDEX, "memory/c.md", "memory/b.md", "memory/a.md", "memory/d.md"]);
        assert_eq!((&first["notes"][3]["title"], &first["texts"], &first["failed"]), (&json!("Shipping"), &Value::Null, &Value::Null));
        assert!(first["notes"][4]["failed"].is_string());
        // The same again: only its revision, and the texts asked for, without their headers.
        let known = first["revision"].as_str();
        assert_eq!(NOTES.list(&notes, None, known, &Texts::Of(Vec::new())), json!({ "revision": known }));
        let asked = NOTES.list(&notes, None, known, &Texts::Of(vec!["memory/a.md".into(), "memory/d.md".into(), "memory/gone.md".into()]));
        assert_eq!(asked["texts"], json!([{ "file": "memory/a.md", "text": "Friday.", "revision": first["notes"][3]["revision"] }]));
        // The two big ones don't fit in one answer: the rest is left for the next.
        let all = NOTES.list(&notes, None, known, &Texts::All);
        assert_eq!(files(all["texts"].clone()), [INDEX, "memory/c.md"]);
        assert_eq!(files(NOTES.list(&notes, None, known, &Texts::Of(vec!["memory/b.md".into()]))["texts"].clone()), ["memory/b.md"]);
        // One of them changed, or part of them can't be looked at any more.
        let half = NOTES.list(&notes, Some("Part is missing."), known, &Texts::Of(Vec::new()));
        assert_eq!((&half["failed"], half["notes"].is_array()), (&json!("Part is missing."), true));
        notes[0].1 = Some(now(&"Long. ".repeat(20), 5.));
        let longer = NOTES.list(&notes, None, known, &Texts::Of(Vec::new()));
        assert!(longer["notes"][0]["line"].as_str().unwrap().contains("Mira reads each time"));
    }

    #[test]
    fn a_save_writes_merges_or_asks_and_never_drops_what_the_bot_wrote() {
        let edit = |revision: &str, text: &str, base: Option<&str>| Edit {
            file: "memory/a.md".into(),
            revision: revision.into(),
            text: text.into(),
            summary: None,
            base: base.map(|text| Base { text: text.into(), summary: None }),
        };
        let there = now(&format!("{HEAD}a\nb\nC\n"), 1.);
        let same = (NOTES.revision)(&there.text);
        assert_eq!(NOTES.change(&edit(&same, "new\n", None), Some(&there), None), Outcome::Write { text: format!("{HEAD}new\n"), merged: false });
        // Changed since: both, where they're apart; else what each says is handed back.
        assert_eq!(NOTES.change(&edit("old", "A\nb\nc\n", Some("a\nb\nc\n")), Some(&there), None), Outcome::Write { text: format!("{HEAD}A\nb\nC\n"), merged: true });
        for base in [Some("a\nb\nc\n"), None] {
            let Outcome::Ask(asked) = NOTES.change(&edit("old", "a\nb\nmine\n", base), Some(&there), None) else { panic!("written over the bot's") };
            assert_eq!((&asked["text"], &asked["theirs"], &asked["yours"], &asked["note"]["revision"]), (&json!("a\nb\nC\n"), &json!("C"), &json!("mine"), &json!(same)));
        }
        // Removed since: asked, and written new only when that's what was picked.
        let Outcome::Ask(gone) = NOTES.change(&edit("old", "mine", None), None, None) else { panic!("written") };
        assert_eq!(gone["gone"], true);
        assert_eq!(NOTES.change(&edit("", "mine", None), None, None), Outcome::Create("mine".into()));
        // It came back meanwhile: that one isn't written over.
        assert!(matches!(NOTES.change(&edit("", "mine", None), Some(&there), None), Outcome::Ask(_)));
    }

    #[test]
    fn a_job_changed_meanwhile_keeps_both_changes_or_says_what_differs() {
        let base = "Ship on Friday.\n\nAsk first.\n\nTell Sam.";
        assert_eq!(over_job(base, "Ship on Monday.", &format!("{base}\r\n")), Ok("Ship on Monday.".into()), "nobody else changed it");
        let theirs = "Ship on Friday.\n\nAsk first.\n\nTell Lena.";
        assert_eq!(over_job(base, "Ship on Monday.\n\nAsk first.\n\nTell Sam.", theirs), Ok("Ship on Monday.\n\nAsk first.\n\nTell Lena.".into()));
        assert_eq!(over_job(base, "Ship on Friday.\n\nAsk first.\n\nTell Kim.", theirs), Err(("Tell Lena.".into(), "Tell Kim.".into())));
        assert_eq!(over_job(base, theirs, theirs), Ok(theirs.into()), "saved again, its answer lost");
        assert_eq!(over_job(base, "", theirs), Err(("Ship on Friday.".into(), String::new())), "cleared");
    }

    #[test]
    fn an_item_about_a_note_goes_and_comes_back_word_for_word() {
        let named = |text: &str, file: &str| {
            let (left, taken) = without(text, file);
            let back = taken.iter().rev().fold(left.clone(), |text, named| with(&text, named).unwrap_or(text));
            assert_eq!(back, text, "put back as it was");
            (left, taken.len())
        };
        let index = "# Shop\n\n- [How we ship](memory/ship.md): on Friday\n  and never later\n- [Photos](memory/photos.md)\n\nSee memory/ship.md before a release.\n";
        assert_eq!(named(index, "memory/ship.md"), ("# Shop\n\n- [Photos](memory/photos.md)\n\nSee memory/ship.md before a release.\n".into(), 1));
        // However it's written: a bare name, another mark, a number, Windows' line ends, no last one.
        for item in ["- memory/ship.md: on Friday", "* `ship.md` on Friday", "1. **[Ship](./ship.md)**", "+ [Ship](ship.md) on Friday"] {
            for (before, after, end) in [("", "\n- other\n", ""), ("- one\r\n", "\r\n- two\r\n", ""), ("- one\n", "", "")] {
                let text = format!("{before}{item}{after}{end}");
                assert_eq!(named(&text, "memory/ship.md").1, 1, "{text:?}");
            }
        }
        // Twice named, both go and both come back.
        assert_eq!(named("- [Ship](memory/ship.md)\n- x\n- [Ship again](memory/ship.md)", "memory/ship.md"), ("- x\n".into(), 2));
        // What says more than where the note is stays.
        for text in [
            "Ship on Friday ([more](memory/ship.md)).\n",
            "- Sam likes mornings, see [ship](memory/ship.md)\n",
            "- [Ship](memory/ship.md) and [photos](memory/photos.md)\n",
            "- [Ship](memory/ship.md)\n  - [Photos](memory/photos.md)\n",
            "- [Ship later](memory/ship-later.md)\n",
            "```\n- [Ship](memory/ship.md)\n```\n",
        ] {
            assert_eq!(without(text, "memory/ship.md"), (text.to_owned(), Vec::new()), "{text:?}");
        }
    }

    #[test]
    fn an_item_comes_back_beside_what_was_over_it_though_the_main_notes_changed() {
        let (_, taken) = without("- a\n- b\n- [Ship](memory/ship.md)\n- c\n", "memory/ship.md");
        let back = |now: &str| with(now, &taken[0]);
        assert_eq!(back("- new\n- a\n- b\n- c\n").as_deref(), Some("- new\n- a\n- b\n- [Ship](memory/ship.md)\n- c\n"));
        assert_eq!(back("- a\n- c").as_deref(), Some("- a\n- [Ship](memory/ship.md)\n- c"), "what was over it is gone: over what was below it");
        assert_eq!(back("- a").as_deref(), Some("- a\n- [Ship](memory/ship.md)\n"), "neither is there: where it was, or the end");
        assert_eq!(back("").as_deref(), Some("- [Ship](memory/ship.md)\n"));
        assert_eq!(back("- [Ship](memory/ship.md)\n"), None, "it's there already");
        // The first of its list, under an empty line: that one is no neighbor to go by.
        let (_, taken) = without("# Shop\n\n- [Ship](memory/ship.md)\n- c\n", "memory/ship.md");
        assert_eq!(with("# Shop\n\nNew.\n\n- c\n", &taken[0]).as_deref(), Some("# Shop\n\nNew.\n\n- [Ship](memory/ship.md)\n- c\n"));
        // The only one there was: under its heading again.
        let (_, taken) = without("# Shop\n- [Ship](memory/ship.md)", "memory/ship.md");
        assert_eq!(with("Hi\n# Shop\n", &taken[0]).as_deref(), Some("Hi\n# Shop\n- [Ship](memory/ship.md)"));
    }
}
