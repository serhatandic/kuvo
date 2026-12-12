//! What list_sessions and list_agents are asked for: by default only what matters now, with every
//! other one a call away (all, or a search's words), a page at a time, so an answer stays small in
//! the context an agent carries along.

use kuvo_engine::folded;
use serde_json::{Map, Value};

/// A day, in milliseconds: what's been active within it is recent.
pub(super) const DAY_MS: i64 = 86_400_000;
/// About how much of a list one answer holds (characters, about 1,500 tokens); more come as pages.
pub(super) const PAGE_CHARS: usize = 6_000;

/// What a list is asked for.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Wanted {
    /// Words each one listed has (in its name, address, project or folder), any case or accent.
    pub search: Option<String>,
    /// Every one, not only what matters now.
    pub all: bool,
    /// Which page, from 1.
    pub page: usize,
}

impl Wanted {
    /// What `args` ask for, or why they can't be.
    pub fn of(args: &Map<String, Value>) -> Result<Self, String> {
        let search = match args.get("search") {
            None | Some(Value::Null) => None,
            Some(Value::String(words)) => {
                Some(words.trim().to_owned()).filter(|words| !words.is_empty())
            }
            Some(_) => return Err("search is words to find, like part of a title.".into()),
        };
        let all = match args.get("all") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(all)) => *all,
            Some(_) => return Err("all is true or false.".into()),
        };
        let page = match args.get("page") {
            None | Some(Value::Null) => 1,
            Some(page) => match page.as_u64().filter(|page| *page >= 1) {
                Some(page) => usize::try_from(page).unwrap_or(usize::MAX),
                None => return Err("page is a whole number from 1.".into()),
            },
        };
        Ok(Self { search, all, page })
    }

    /// Whether one known by `words` (its name, address, project, folder) is what search finds:
    /// it has every word searched for.
    pub fn finds(&self, words: &[&str]) -> bool {
        let Some(search) = &self.search else {
            return true;
        };
        let words = folded(&words.join(" "));
        folded(search)
            .split_whitespace()
            .all(|word| words.contains(word))
    }

    /// The arguments that ask for the same again, from `page`.
    pub fn again(&self, page: usize) -> String {
        let mut said = Vec::new();
        if self.all {
            said.push("all: true".to_owned());
        }
        if let Some(search) = &self.search {
            said.push(format!("search: {}", Value::from(search.as_str())));
        }
        said.push(format!("page: {page}"));
        said.join(", ")
    }
}

/// Whether one of the caller's sessions, as its row has it, has every word of `search` (in its
/// title, address, project or folder); any does where nothing's searched for.
pub(crate) fn search_finds(search: &str, row: &Value) -> bool {
    let wanted = Wanted {
        search: Some(search.to_owned()).filter(|search| !search.trim().is_empty()),
        ..Wanted::default()
    };
    let text = |field: &str| row[field].as_str().unwrap_or_default();
    wanted.finds(&[
        text("title"),
        text("session"),
        text("project"),
        text("folder"),
    ])
}

/// `items` in pages of about `PAGE_CHARS` each (each item at least, however long), as `size`
/// measures them: the page asked for (from 1), and how many there are; or, past the last, how
/// many there are.
pub(super) fn page_of<T>(
    items: Vec<T>,
    size: impl Fn(&T) -> usize,
    page: usize,
) -> Result<(Vec<T>, usize), usize> {
    let mut pages: Vec<Vec<T>> = Vec::new();
    let mut filled = 0;
    for item in items {
        let length = size(&item) + 1;
        match pages.last_mut() {
            Some(last) if filled + length <= PAGE_CHARS => {
                filled += length;
                last.push(item);
            }
            _ => {
                filled = length;
                pages.push(vec![item]);
            }
        }
    }
    let count = pages.len().max(1);
    if page > count {
        return Err(count);
    }
    let chosen = pages.into_iter().nth(page - 1).unwrap_or_default();
    Ok((chosen, count))
}

/// "1 session", "3 sessions".
pub(super) fn some(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn asked(args: Value) -> Result<Wanted, String> {
        Wanted::of(args.as_object().unwrap())
    }

    #[test]
    fn what_a_list_is_asked_for() {
        assert_eq!(
            asked(json!({})),
            Ok(Wanted {
                search: None,
                all: false,
                page: 1
            })
        );
        assert_eq!(
            asked(json!({"search": "  Release ", "all": true, "page": 3})),
            Ok(Wanted {
                search: Some("Release".into()),
                all: true,
                page: 3
            })
        );
        assert_eq!(asked(json!({"search": "  "})).unwrap().search, None);
        assert!(asked(json!({"page": 0})).is_err());
        assert!(asked(json!({"page": "two"})).is_err());
        assert!(asked(json!({"all": "yes"})).is_err());
        assert!(asked(json!({"search": 4})).is_err());
    }

    #[test]
    fn a_search_finds_every_word_in_any_case_or_accent() {
        let wanted = asked(json!({"search": "release NOTES"})).unwrap();
        assert!(wanted.finds(&["Write the Release notes", "ses_a"]));
        assert!(!wanted.finds(&["Release", "ses_a"]));
        let wanted = asked(json!({"search": "cafe"})).unwrap();
        assert!(wanted.finds(&["Café menu"]));
        assert!(asked(json!({})).unwrap().finds(&["anything"]));
        let row = json!({"title": "Old work 7", "session": "ses_old7", "folder": "/tmp/api"});
        assert!(search_finds("old WORK 7", &row) && search_finds("ses_old7", &row));
        assert!(search_finds("api", &row) && search_finds("", &row));
        assert!(!search_finds("Old work 8", &row));
    }

    #[test]
    fn pages_hold_about_a_page_each_and_none_past_the_last() {
        let lines: Vec<String> = (0..30).map(|n| format!("{n:0>499}")).collect();
        let (first, count) = page_of(lines.clone(), String::len, 1).unwrap();
        // (Each line, with its line break, is 500: twelve fill a page.)
        assert_eq!((first.len(), count), (12, 3));
        let (last, _) = page_of(lines.clone(), String::len, 3).unwrap();
        assert_eq!(last, lines[24..].to_vec());
        assert_eq!(page_of(lines, String::len, 4).err(), Some(3));
        assert_eq!(page_of(Vec::<String>::new(), String::len, 1).unwrap().1, 1);
        let long = vec!["x".repeat(PAGE_CHARS * 2)];
        assert_eq!(page_of(long, String::len, 1).unwrap().0.len(), 1);
    }
}
