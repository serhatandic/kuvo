//! The desktop app's one search, beside conversations: Work Queue items by number, title and what
//! they say, and the sessions bots started. All of it from this computer's own copies.

use super::{
    github::Seen,
    refs::References,
    sessions::Sessions,
    status,
    store::{Error, Item, Store},
    told, view,
};
use kuvo_peers::{reach::Millis, session_rows::SessionRows, setup_lists::View};
use serde_json::{Value, json};

/// The most of each it answers; the counts say how many there are.
const MOST: usize = 50;

/// How well an item fits what was asked, the best first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    Number,
    NumberStart,
    Title,
    Said,
}

struct Asked {
    /// Lower case.
    words: Vec<String>,
    /// Digits, as an item's number is typed (`6744`, `#6744`).
    number: Option<String>,
    /// `#` in front: only a number.
    only_number: bool,
}

impl Asked {
    fn read(text: &str) -> Self {
        let digits = text.strip_prefix('#').unwrap_or(text);
        let number = (!digits.is_empty() && digits.len() < 7 && digits.bytes().all(|digit| digit.is_ascii_digit())).then(|| digits.to_owned());
        Self {
            words: text.to_lowercase().split_whitespace().map(str::to_owned).collect(),
            only_number: number.is_some() && text.starts_with('#'),
            number,
        }
    }

    fn numbered(&self, number: f64) -> Option<Fit> {
        let wanted = self.number.as_deref()?;
        let number = number.to_string();
        (number == wanted)
            .then_some(Fit::Number)
            .or_else(|| number.starts_with(wanted).then_some(Fit::NumberStart))
    }

    fn fit(&self, numbers: impl IntoIterator<Item = f64>, title: &str, said: impl FnOnce() -> String) -> Option<Fit> {
        if let Some(fit) = numbers.into_iter().filter_map(|number| self.numbered(number)).min() {
            return Some(fit);
        }
        if self.only_number || self.words.is_empty() {
            return None;
        }
        let title = title.to_lowercase();
        let missing: Vec<_> = self.words.iter().filter(|word| !title.contains(word.as_str())).collect();
        if missing.is_empty() {
            return Some(Fit::Title);
        }
        let said = said().to_lowercase();
        missing.into_iter().all(|word| said.contains(word.as_str())).then_some(Fit::Said)
    }
}

/// What an item says beside its title: its description, where it's from and its notes.
fn said(item: &Item) -> String {
    let mut parts = vec![item.body.as_ref()];
    if let Some(source) = item.source() {
        parts.extend(["ref", "name"].iter().filter_map(|key| source[*key].as_str()));
    }
    parts.extend(item.notes.iter().filter_map(|note| note["text"].as_str()));
    parts.join("\n\n")
}

/// The words around where `text` has what was asked: all of it together, else one word of it that
/// the title doesn't have.
fn line(text: &str, asked: &str, words: &[String], title: &str) -> Option<String> {
    let title = title.to_lowercase();
    std::iter::once(asked)
        .chain(words.iter().map(String::as_str).filter(|word| !title.contains(word)))
        .find_map(|words| kuvo_engine::words_around(text, words))
}

struct Found<'a> {
    fit: Fit,
    closed: bool,
    updated: f64,
    id: &'a str,
    number: Option<f64>,
    title: &'a str,
    /// The item, where it's found only by what it says.
    said: Option<&'a Item>,
}

/// What `text` finds. Without any: the items waiting for you, and what `ids` name (`places`),
/// which a client went to before and can't name itself.
pub(super) fn find(store: &Store, references: &References, peers: &View, now: Millis, text: &str, ids: &[String]) -> Result<Value, Error> {
    let asked = Asked::read(text);
    let all = store.items()?;
    let seen = Seen::read(store)?;
    // (What a computer on an older version last told of its own items: none once it's updated.)
    let elsewhere = told::items_elsewhere(store, &all, peers, "all", &Sessions::default(), &[], now)?;
    let mut found: Vec<Found> = Vec::new();
    for item in all.iter().filter(|item| item.removed.is_none()) {
        let standing = || view::status_now(item, references, &seen);
        let fit = if text.is_empty() {
            (item.status == "needs-you" && standing() == "needs-you").then_some(Fit::Title)
        } else {
            let aliases = view::number_aliases(item);
            let numbers = item.number.into_iter().chain(aliases.iter().filter_map(|alias| alias["number"].as_f64()));
            asked.fit(numbers, &item.title, || said(item))
        };
        if let Some(fit) = fit {
            found.push(Found {
                fit,
                closed: status::closed(&standing()),
                updated: item.updated.at,
                id: &item.id,
                number: item.number,
                title: &item.title,
                said: (fit == Fit::Said).then_some(item.as_ref()),
            });
        }
    }
    for row in &elsewhere.items {
        let title = row["title"].as_str().unwrap_or_default();
        let fit = if text.is_empty() {
            (row["status"] == "needs-you").then_some(Fit::Title)
        } else {
            asked.fit(row["number"].as_f64(), title, String::new)
        };
        if let (Some(fit), Some(id)) = (fit, row["id"].as_str()) {
            found.push(Found {
                fit,
                closed: row["status"].as_str().is_some_and(status::closed),
                updated: row["updated"]["at"].as_f64().unwrap_or_default(),
                id,
                number: row["number"].as_f64(),
                title,
                said: None,
            });
        }
    }
    found.sort_by(|a, b| {
        (a.fit, a.closed)
            .cmp(&(b.fit, b.closed))
            // (Of the numbers that begin with the digits typed, the shortest is the nearest.)
            .then_with(|| if a.fit == Fit::NumberStart { a.number.partial_cmp(&b.number).unwrap_or(std::cmp::Ordering::Equal) } else { std::cmp::Ordering::Equal })
            .then_with(|| b.updated.total_cmp(&a.updated))
            .then_with(|| a.id.cmp(b.id))
    });
    let items: Vec<Value> = found
        .iter()
        .take(MOST)
        .map(|found| {
            let mut row = json!({"id": found.id, "title": found.title});
            if let Some(number) = found.number {
                row["number"] = json!(number as i64);
            }
            if let Some(line) = found.said.and_then(|item| line(&said(item), text, &asked.words, &item.title)) {
                row["line"] = line.into();
            }
            row
        })
        .collect();
    let mut answer = json!({"sessions": [], "sessionsFound": 0, "items": items, "itemsFound": found.len()});
    if !text.is_empty() {
        let (sessions, count) = SessionRows::of(peers, now).bots_named(text, MOST);
        answer["sessions"] = json!(sessions);
        answer["sessionsFound"] = count.into();
    } else if !ids.is_empty() {
        let rows = SessionRows::of(peers, now);
        let named = |id: &String| all.iter().find(|item| item.id == *id && item.removed.is_none());
        answer["places"] = json!({
            "sessions": ids.iter().filter_map(|id| rows.row(id)).collect::<Vec<_>>(),
            "items": ids.iter().filter_map(named).map(|item| {
                let mut row = json!({"id": item.id, "title": item.title});
                if let Some(number) = item.number {
                    row["number"] = json!(number as i64);
                }
                row
            }).collect::<Vec<_>>(),
        });
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_found_whole_first_and_never_by_what_only_mentions_it() {
        let asked = Asked::read("#6744");
        assert!(asked.fit([6744.0], "Reword the update page", String::new) == Some(Fit::Number));
        assert!(asked.fit([67441.0], "Another", String::new) == Some(Fit::NumberStart));
        assert!(asked.fit([12.0], "See #6744", || "Follows #6744".into()).is_none());
        // (Without the mark, what says it is found too, under the item itself.)
        let asked = Asked::read("6744");
        assert!(asked.fit([12.0], "See #6744", String::new) == Some(Fit::Title));
        assert!(Fit::Number < Fit::NumberStart && Fit::NumberStart < Fit::Title && Fit::Title < Fit::Said);
    }

    #[test]
    fn words_are_found_in_any_order_and_what_was_said_has_the_words_around_it() {
        let asked = Asked::read("Page update");
        assert!(asked.fit([], "Update the page", String::new) == Some(Fit::Title));
        assert!(asked.fit([], "Update it", || "On its own page.".into()) == Some(Fit::Said));
        assert!(asked.fit([], "Update it", String::new).is_none());
        assert_eq!(line("On its own **page**.", "Page update", &asked.words, "Update it").as_deref(), Some("On its own page."));
    }
}
