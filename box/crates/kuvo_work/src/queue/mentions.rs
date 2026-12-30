//! Keep Work Queue references bound to the items they first named.
use super::store::{Item, item_id};
pub(super) use kuvo_protocol::queue_mentions::{Mention, Mentions};
use serde::{Deserialize, Serialize};
use std::{collections::{HashMap, HashSet}, sync::Arc};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Index {
    pub body: Vec<Mention>,
    pub notes: Vec<Vec<Mention>>,
    pub targets: Vec<String>,
}

impl Index {
    pub fn read(item: &Item) -> Option<Self> {
        let index: Self = serde_json::from_value(item.saved.get("mentionIndex")?.clone()).ok()?;
        (index.notes.len() == item.notes().len()
            && index.targets.iter().all(|id| item_id(id))
            && live_ranges(&item.body, &index.body)
            && index.notes.iter().zip(item.notes().iter()).all(|(ranges, note)| {
                live_ranges(note["text"].as_str().unwrap_or_default(), ranges)
            }))
        .then_some(index)
    }

    pub fn rebuild(parser: &Mentions, item: &Item, all: &[Arc<Item>], prior: Option<&Self>) -> Self {
        Self::rebuild_numbered(parser, item, all, &numbered(all), prior)
    }

    /// As `rebuild`, with each live item's number (`numbered(all)`) read once for every item.
    fn rebuild_numbered<'a>(
        parser: &Mentions,
        item: &'a Item,
        all: &'a [Arc<Item>],
        numbered: &HashMap<u32, &'a str>,
        prior: Option<&'a Self>,
    ) -> Self {
        let links = super::store::array(item.saved.get("mentionLinks"));
        let mut by_number = std::borrow::Cow::Borrowed(numbered);
        for link in links {
            if link["kind"].as_str() != Some("mentions") {
                continue;
            }
            if let Some(other) = all
                .iter()
                .find(|other| link["item"].as_str() == Some(other.id.as_str()))
                && let Some(number) = other.number.filter(|number| *number < 1_000_000.0)
            {
                by_number.to_mut().insert(number as u32, &other.id);
            }
        }
        if let Some(prior) = prior {
            for mention in std::iter::once(&prior.body).chain(&prior.notes).flatten() {
                if let Some(id) = &mention.item {
                    by_number.to_mut().insert(mention.number, id);
                }
            }
        }
        let bind = |text: &str| {
            parser
                .find(text)
                .into_iter()
                .map(|mut range| {
                    if let Some(id) = by_number.get(&range.number).filter(|id| **id != item.id) {
                        range.item = Some((*id).to_owned());
                    }
                    range
                })
                .collect::<Vec<_>>()
        };
        let body = bind(&item.body);
        let notes: Vec<_> = item
            .notes()
            .iter()
            .map(|note| bind(note["text"].as_str().unwrap_or_default()))
            .collect();
        Self::from_ranges(body, notes)
    }

    pub(crate) fn from_ranges(body: Vec<Mention>, notes: Vec<Vec<Mention>>) -> Self {
        let mut seen = HashSet::new();
        let targets = std::iter::once(&body)
            .chain(&notes)
            .flatten()
            .filter_map(|range| range.item.as_ref())
            .filter(|id| seen.insert(*id))
            .cloned()
            .collect();
        Self {
            body,
            notes,
            targets,
        }
    }
}

/// Each live item by its number (the first, where two have one).
fn numbered(all: &[Arc<Item>]) -> HashMap<u32, &str> {
    let mut by_number = HashMap::new();
    for other in all.iter().filter(|other| other.removed.is_none()) {
        if let Some(number) = other.number.filter(|number| *number < 1_000_000.0) {
            by_number.entry(number as u32).or_insert(other.id.as_str());
        }
    }
    by_number
}

/// Whether `text` has `#` and then `number` (with any leading zeros, as the parser reads it):
/// every text that mentions it, and some that don't (in code, say).
fn may_name(text: &str, number: u32) -> bool {
    text.split('#').skip(1).any(|after| {
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        after[..digits].trim_start_matches('0').parse::<u32>().ok().or((digits > 0).then_some(0)) == Some(number)
    })
}

fn live_ranges(text: &str, ranges: &[Mention]) -> bool {
    let units: Vec<_> = text.encode_utf16().collect();
    let mut previous = 0;
    ranges.iter().all(|range| {
        let Some(chars) = units.get(range.start..range.end) else {
            return false;
        };
        if range.start < previous || !range.item.as_deref().is_none_or(item_id) {
            return false;
        }
        previous = range.end;
        let [35, digits @ ..] = chars else {
            return false;
        };
        (1..=6).contains(&digits.len())
            && digits.iter().all(|digit| (48..=57).contains(digit))
            && digits
                .iter()
                .fold(0, |n, digit| n * 10 + u32::from(digit - 48))
                == range.number
    })
}

/// A valid, already-bound range is never rebound by an unrelated write.
/// As-yet-unbound ranges can gain their item when a number arrives. A missing
/// index (an item saved by an older version) is made on each read (`recover`)
/// and saved with the item's own next change, never by another item's write:
/// that would rewrite every item of an older queue at once (#5605).
pub(super) fn needs_sync(item: &Item) -> bool {
    Index::read(item).is_some_and(|index| {
        std::iter::once(&index.body)
            .chain(&index.notes)
            .flatten()
            .any(|range| range.item.is_none())
    })
}

pub(super) fn before_numbering(items: &[Arc<Item>]) -> Option<HashMap<String, u32>> {
    items.iter().any(|item| needs_sync(item)).then(|| {
        items
            .iter()
            .filter(|item| item.removed.is_none())
            .filter_map(|item| {
                Some((
                    item.id.clone(),
                    item.number.filter(|number| *number < 1_000_000.0)? as u32,
                ))
            })
            .collect()
    })
}

pub(super) fn sync_indexes(items: &[Arc<Item>], before: &HashMap<String, u32>) -> Vec<(usize, Index)> {
    let by_number = numbered(items);
    items
        .iter()
        .enumerate()
        .filter_map(|(at, item)| {
            let mut index = Index::read(item)?;
            let mut changed = false;
            for range in std::iter::once(&mut index.body)
                .chain(&mut index.notes)
                .flatten()
            {
                if range.item.is_none()
                    && let Some(id) = by_number
                        .get(&range.number)
                        .filter(|id| **id != item.id && before.get(**id) != Some(&range.number))
                {
                    range.item = Some((*id).to_owned());
                    changed = true;
                }
            }
            changed.then(|| (at, Index::from_ranges(index.body, index.notes)))
        })
        .collect()
}

/// Rewrite only Work Queue references (not code, links or issue numbers) in the old queue's
/// numbering space. The parser reports UTF-16 ranges, as the saved mention index does.
pub(super) fn rewrite_joined(
    parser: &Mentions, row: &mut serde_json::Value, item: &Item, incoming: &[Arc<Item>],
    assigned: &HashMap<String, u64>, numbers: &HashMap<u32, u64>,
) {
    let mut index = Index::read(item).unwrap_or_else(|| Index::rebuild(parser, item, incoming, None));
    let rewrite = |field: &mut serde_json::Value, ranges: &mut Vec<Mention>| {
        let Some(text) = field.as_str() else { return };
        let words: Vec<u16> = text.encode_utf16().collect();
        let mut out = Vec::with_capacity(words.len());
        let mut at = 0;
        for mention in ranges {
            out.extend_from_slice(&words[at..mention.start]);
            let start = mention.start;
            at = mention.end;
            let number = mention.item.as_ref().and_then(|id| assigned.get(id)).copied();
            mention.start = out.len();
            if let Some(number) = number {
                mention.number = number as u32;
                out.extend(format!("#{number}").encode_utf16());
            } else {
                out.extend_from_slice(&words[start..at]);
            }
            mention.end = out.len();
        }
        out.extend_from_slice(&words[at..]);
        *field = String::from_utf16_lossy(&out).into();
    };
    if let Some(body) = row.get_mut("body") {
        rewrite(body, &mut index.body);
    }
    let mut notes = item.notes().to_vec();
    for (note, ranges) in notes.iter_mut().zip(&mut index.notes) {
        if let Some(value) = note.get_mut("text") {
            rewrite(value, ranges);
        }
    }
    row["notes"] = serde_json::json!(notes);
    if let Some(title) = row.get_mut("title") {
        let mut ranges = parser.find(title.as_str().unwrap_or_default());
        for mention in &mut ranges {
            if let Some(number) = numbers.get(&mention.number) {
                mention.item = assigned.iter().find(|(_, candidate)| *candidate == number).map(|(id, _)| id.clone());
            }
        }
        rewrite(title, &mut ranges);
    }
    if let Some(fields) = row.as_object_mut() {
        fields.remove("mentionLinks");
        fields.insert("mentionIndex".into(), serde_json::json!(Index::from_ranges(index.body, index.notes)));
    }
}

/// COMPAT(2027-03-11): An item saved by an older version may be missing an index. Rebuild it in
/// memory until the item's own next write, without touching a saved, valid binding:
/// for the item at `shown`, and for each other that may mention it (its text has
/// `#` and that item's number: a mention binds an item only through its number).
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub(super) fn recover(parser: &Mentions, items: &mut [Arc<Item>], shown: usize) {
    let by_number = numbered(items);
    let named = items[shown].number.filter(|number| *number < 1_000_000.0).map(|number| number as u32);
    let names = |item: &Item| {
        named.is_some_and(|named| {
            std::iter::once(&*item.body)
                .chain(item.notes().iter().map(|note| note["text"].as_str().unwrap_or_default()))
                .any(|text| may_name(text, named))
        })
    };
    let updates: Vec<_> = items
        .iter()
        .enumerate()
        .filter(|(index, item)| (*index == shown || names(item)) && Index::read(item).is_none())
        .map(|(index, item)| (index, Index::rebuild_numbered(parser, item, items, &by_number, None)))
        .collect();
    for (index, rebuilt) in updates {
        let saved = Arc::make_mut(&mut Arc::make_mut(&mut items[index]).saved);
        saved.insert("mentionIndex".into(), serde_json::json!(rebuilt));
        saved.remove("mentionLinks");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_text_may_name_a_number_as_the_parser_reads_it() {
        assert!(super::may_name("Follows on from #8.", 8));
        assert!(super::may_name("see #008", 8), "with leading zeros");
        assert!(!super::may_name("see #80 and #18", 8));
        assert!(!super::may_name("no number here: #", 8));
    }
}
