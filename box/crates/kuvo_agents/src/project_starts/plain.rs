//! What's read here is read again by the agent that opens the file, with a reader of its own. So only
//! what every reader takes the same way counts as read. Anything two of them could take differently
//! makes the file one that can't be read, which holds the project like any other entry: a comment
//! ended by another line break, a text filled in before the rest is looked at, a name that's there
//! twice, a header that ends elsewhere for one of them.

use std::{collections::HashSet, fmt, path::Path};

use serde::{Deserializer, de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor}};
use serde_json::Value;

const ODD: &str = "Agents could read it in different ways.";
/// What some agents fill in throughout a settings file before they take it apart (`{env:NAME}`).
const REFERENCES: [&str; 2] = ["{env:", "{file:"];

/// A name whichever way it's written, for the systems and agents to which that's the same.
pub(super) fn folded(name: &str) -> String {
    name.to_uppercase().to_lowercase()
}

/// Whether `file` is one an agent opens as `name` (`SKILL.md`, or with its folder).
pub(super) fn is_named(file: &Path, name: &str) -> bool {
    let mut parts = file.components().rev();
    name.rsplit('/').all(|name| parts.next().is_some_and(|part| folded(&part.as_os_str().to_string_lossy()) == folded(name)))
}

pub(super) fn ends_in(file: &Path, end: &str) -> bool {
    file.extension().is_some_and(|own| own.eq_ignore_ascii_case(end))
}

/// A settings file's object, with comments or without.
pub(super) fn settings(text: &str) -> Result<Value, &'static str> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let settings = kuvo_store::settings::settings_object(text.as_bytes())?;
    let filled = references(text)?;
    let once = kuvo_store::settings::settings_text(text.as_bytes())
        .is_ok_and(|text| Once.deserialize(&mut serde_json::Deserializer::from_slice(&text)).is_ok());
    // (One written with escapes is a reference only to who takes the file apart first.)
    let mut values = Vec::new();
    super::strings(&settings, &mut values);
    let meant: usize = values.iter().map(|value| REFERENCES.iter().map(|start| value.matches(start).count()).sum::<usize>()).sum();
    if once && meant == filled { Ok(settings) } else { Err(ODD) }
}

/// Whether each reader ends a line at the same places in it, and shows all of it.
pub(super) fn lines(text: &str) -> Result<(), &'static str> {
    let text = text.replace("\r\n", "\n");
    if text.chars().any(breaks) { Err(ODD) } else { Ok(()) }
}

/// What ends a line, or the text, for some and not for others.
fn breaks(c: char) -> bool {
    c.is_control() && !matches!(c, '\n' | '\t') || matches!(c, '\u{2028}' | '\u{2029}')
}

#[derive(Clone, Copy, PartialEq)]
enum In {
    Structure,
    Text,
    Line,
    Block,
}

/// How many references the texts in `text` have. Each has to be whole within one of them, or in a
/// comment that ends with its line: what's filled in then changes nothing around it.
fn references(text: &str) -> Result<usize, &'static str> {
    let mut found = 0;
    let mut within = In::Structure;
    // (Where the text or comment it's in began.)
    let (mut began, mut at) = (0, 0);
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let mut next = at + c.len_utf8();
        if breaks(c) && !rest.starts_with("\r\n") {
            return Err(ODD);
        }
        if let Some(start) = REFERENCES.iter().find(|start| rest.starts_with(**start)) {
            let named = rest[start.len()..].split_once('}').map(|(name, _)| name);
            let whole = named.is_some_and(|name| !name.is_empty() && !name.contains(['{', '"', '\\', '\n']));
            // (`{fi{env:NONE}le:…` is another one once the first is filled in.)
            let joined = text[began..at].rsplit_once('{').is_some_and(|(_, before)| "file:".starts_with(before));
            if !whole || joined || !matches!(within, In::Text | In::Line) {
                return Err(ODD);
            }
            found += usize::from(within == In::Text);
        }
        match within {
            In::Structure if c == '"' => (within, began) = (In::Text, next),
            In::Structure if rest.starts_with("//") => (within, began) = (In::Line, next),
            In::Structure if rest.starts_with("/*") => (within, next) = (In::Block, at + 2),
            In::Text if c == '\\' => next += rest[1..].chars().next().map_or(0, char::len_utf8),
            In::Text if c == '"' => within = In::Structure,
            In::Line if c == '\n' => within = In::Structure,
            In::Block if rest.starts_with("*/") => (within, next) = (In::Structure, at + 2),
            _ => {}
        }
        at = next;
    }
    Ok(found)
}

/// JSON in which no name is there twice in one object (one reader keeps the first, another the last),
/// is filled in, or means more than a name to JavaScript.
struct Once;

impl<'de> DeserializeSeed<'de> for Once {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<(), D::Error> {
        from.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Once {
    type Value = ();

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("JSON with each name once")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut names = HashSet::new();
        while let Some(name) = map.next_key::<String>()? {
            if name == "__proto__" || REFERENCES.iter().any(|start| name.contains(start)) || !names.insert(name) {
                return Err(A::Error::custom(ODD));
            }
            map.next_value_seed(Once)?;
        }
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<(), A::Error> {
        while list.next_element_seed(Once)?.is_some() {}
        Ok(())
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> { Ok(()) }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> { Ok(()) }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> { Ok(()) }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> { Ok(()) }
    fn visit_str<E>(self, _: &str) -> Result<(), E> { Ok(()) }
    fn visit_unit<E>(self) -> Result<(), E> { Ok(()) }
}

/// Where the line `text` begins with ends, if there's only `---` on it.
fn line_end(text: &str) -> Option<usize> {
    let rest = text.strip_prefix("---")?.trim_start_matches([' ', '\t']);
    (rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n")).then_some(text.len() - rest.len())
}

/// A text's header and what's after it; no header where there's none for anybody. Its two lines are
/// just `---`, and nothing before the second has that in it: some end it at the first they see.
pub(super) fn header(file: &str) -> Result<Option<(&str, &str)>, &'static str> {
    let file = file.strip_prefix('\u{feff}').unwrap_or(file);
    if !file.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}').starts_with("---") {
        return Ok(None);
    }
    let start = line_end(file).ok_or(ODD)?;
    let end = 3 + file[3..].find("---").ok_or(ODD)?;
    let ends = line_end(&file[end..]).ok_or(ODD)?;
    let header = file.get(start..end).filter(|header| header.ends_with('\n')).ok_or(ODD)?;
    lines(header)?;
    let text = &file[end + ends..];
    let text = text.strip_prefix("\r\n").or_else(|| text.strip_prefix('\n')).unwrap_or(text);
    Ok(Some((header, text)))
}
