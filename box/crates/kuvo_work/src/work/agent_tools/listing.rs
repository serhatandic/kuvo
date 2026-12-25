//! What list_sessions and list_agents are asked for: by default only what matters now, with every
//! other one a call away (all, or a search's words), a page at a time, so an answer stays small in
//! the context an agent carries along.

use kuvo_engine::folded;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// A day, in milliseconds: what's been active within it is recent.
pub(super) const DAY_MS: i64 = 86_400_000;
/// About how much of a list one answer holds of each computer's (characters, about 1,500 tokens);
/// more come as pages.
pub(crate) const PAGE_CHARS: usize = 6_000;
/// How much of one mail a page's rows from another computer take (bytes, as JSON).
const PAGE_MAIL: usize = 21_500;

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

    /// What another computer is asked for: its rows on this same page, laid out after those
    /// `laid` has. (An earlier Kuvo passes by what it doesn't know, and gives its latest.)
    pub fn there(&self, laid: Laid) -> Map<String, Value> {
        let mut args = Map::new();
        if self.all {
            args.insert("all".into(), json!(true));
        }
        if let Some(search) = &self.search {
            args.insert("search".into(), json!(search));
        }
        args.insert("page".into(), json!(self.page));
        args.insert("after".into(), json!(laid));
        args
    }
}

/// Where a list's pages stand as it's laid out, each other computer's rows after those here: how
/// many there are so far, and how much the last one holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Laid {
    pages: usize,
    filled: usize,
}

/// What another computer says beside its rows on a page: where the pages stand after all of its
/// own, how many sessions it has in all, and how many of them aren't listed.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Told {
    laid: Laid,
    pub count: usize,
    older: usize,
}

impl Told {
    /// As another computer's answer has it; none from an earlier Kuvo, which gives only its latest.
    pub fn of(answer: &Value) -> Option<Self> {
        Told::deserialize(&answer["paged"]).ok()
    }
}

/// One page of a list as it's laid out: every item is put on it in order, and those on the page
/// wanted are kept.
pub(crate) struct Page<T> {
    wanted: usize,
    laid: Laid,
    /// How much of a mail the last page's items take.
    mailed: usize,
    pub items: Vec<T>,
    /// How many there are, those not listed too.
    pub count: usize,
    /// How many aren't listed.
    pub older: usize,
}

impl<T> Page<T> {
    /// Page `wanted` (from 1), laid out on from `laid`.
    pub fn new(wanted: usize, laid: Laid) -> Self {
        Self { wanted, laid, mailed: 0, items: Vec::new(), count: 0, older: 0 }
    }

    /// One more, not listed.
    pub fn pass(&mut self) {
        self.count += 1;
        self.older += 1;
    }

    /// One more, listed: `size` long as it's said, and `mail` in a mail (0 where it isn't
    /// mailed). It goes on the last page while there's room for it, else on a new one.
    pub fn put(&mut self, item: T, size: usize, mail: usize) {
        self.count += 1;
        let length = size.saturating_add(1);
        let fits = self.laid.pages > 0
            && self.laid.filled.saturating_add(length) <= PAGE_CHARS
            && self.mailed.saturating_add(mail) <= PAGE_MAIL;
        if fits {
            self.laid.filled += length;
            self.mailed += mail;
        } else {
            self.laid = Laid { pages: self.laid.pages.saturating_add(1), filled: length };
            self.mailed = mail;
        }
        if self.laid.pages == self.wanted {
            self.items.push(item);
        }
    }

    /// Another computer's, which laid its own out after those here: those on this page. There
    /// are as many pages as the one with the most fills.
    pub fn take(&mut self, told: Told, items: impl IntoIterator<Item = T>) {
        self.laid = self.laid.max(told.laid);
        self.count = self.count.saturating_add(told.count);
        self.older = self.older.saturating_add(told.older);
        self.items.extend(items);
    }

    /// The page as it's taken into another (`take`).
    pub fn told(self) -> (Told, Vec<T>) {
        (Told { laid: self.laid, count: self.count, older: self.older }, self.items)
    }

    /// How far the pages go now, for the other computers to go on from.
    pub fn laid(&self) -> Laid {
        self.laid
    }

    /// How many pages there are.
    pub fn pages(&self) -> usize {
        self.laid.pages.max(1)
    }
}

impl Page<Value> {
    /// One of the rows here as another computer is told it: short where it isn't said `whole`.
    /// `size` measures it as it's said there.
    pub fn put_row(&mut self, row: Value, whole: bool, size: impl Fn(&Value) -> usize) {
        let (row, mail) = mailed(if whole { row } else { short_row(&row) });
        let size = size(&row);
        self.put(row, size, mail);
    }

    /// The page as the other computer is told it.
    pub fn answer(self) -> String {
        let (told, rows) = self.told();
        json!({ "rows": rows, "paged": told }).to_string()
    }
}

/// What an older session's short line says, and no more (`short`: it isn't said whole).
fn short_row(row: &Value) -> Value {
    let mut short = Map::new();
    for field in ["session", "title", "project", "folder", "state", "active", "started"] {
        if let Some(value) = row.get(field).filter(|value| !value.is_null()) {
            short.insert(field.into(), value.clone());
        }
    }
    short.insert("short".into(), json!(true));
    Value::Object(short)
}

/// A row and what it takes of a mail: one too long for a mail of its own has its texts cut, so
/// every row can go.
fn mailed(mut row: Value) -> (Value, usize) {
    // (With the comma after it.)
    let size = |row: &Value| row.to_string().len() + 1;
    let whole = size(&row);
    if whole <= PAGE_MAIL {
        return (row, whole);
    }
    if let Some(fields) = row.as_object_mut() {
        for field in ["lastReply", "replyBeforeStop", "leftRunning"] {
            fields.shift_remove(field);
        }
        for value in fields.values_mut() {
            if let Value::String(text) = value
                && text.chars().count() > 200
            {
                *text = text.chars().take(199).chain(['…']).collect();
            }
        }
    }
    let cut = size(&row);
    (row, cut)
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
pub(crate) fn page_of<T>(
    items: Vec<T>,
    size: impl Fn(&T) -> usize,
    page: usize,
) -> Result<(Vec<T>, usize), usize> {
    let mut laid = Page::new(page, Laid::default());
    for item in items {
        let length = size(&item);
        laid.put(item, length, 0);
    }
    let count = laid.pages();
    if page > count {
        return Err(count);
    }
    Ok((laid.items, count))
}

/// "1 session", "3 sessions".
pub(super) fn some(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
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

    /// A session as its computer has it, `n`th of its own.
    fn session(computer: &str, n: usize, title: &str) -> Value {
        json!({
            "session": format!("ses_{computer}{n}"), "title": format!("{title} {n}"),
            "folder": format!("/home/ada/{computer}"), "state": "finished",
            "started": 1, "active": 2, "tokens": 900, "startedBy": "ses_lead", "depth": 1,
        })
    }

    fn said(row: &Value) -> String {
        let text = |field: &str| row[field].as_str().unwrap_or_default();
        format!("- {} (address {}), in {}: {}", text("title"), text("session"), text("folder"), text("state"))
    }

    /// What another computer answers when asked with `args`, as it goes by mail.
    fn answered(rows: &[Value], args: &Map<String, Value>) -> String {
        let wanted = Wanted::of(args).unwrap();
        let after = Laid::deserialize(&args["after"]).unwrap();
        let mut page = Page::new(wanted.page, after);
        for row in rows {
            if search_finds(wanted.search.as_deref().unwrap_or_default(), row) {
                page.put_row(row.clone(), false, |row| said(row).len());
            } else {
                page.pass();
            }
        }
        page.answer()
    }

    /// Every page of the list of `here` and then `there`'s sessions, as `args` ask for it: each
    /// page's addresses. What a page has of each computer, and each mail, is checked to stay
    /// within its size.
    fn walked(here: &[Value], there: &[&[Value]], args: Value) -> Vec<Vec<String>> {
        let mut pages = Vec::new();
        loop {
            let mut args = args.clone();
            args["page"] = json!(pages.len() + 1);
            let wanted = asked(args).unwrap();
            let mut page = Page::new(wanted.page, Laid::default());
            for row in here {
                if search_finds(wanted.search.as_deref().unwrap_or_default(), row) {
                    page.put(row.clone(), said(row).len(), 0);
                } else {
                    page.pass();
                }
            }
            let mut parts = vec![page.items.clone()];
            let asked = wanted.there(page.laid());
            for rows in there {
                let text = answered(rows, &asked);
                assert!(text.len() <= 22_000, "a mail of {}", text.len());
                let answer: Value = serde_json::from_str(&text).unwrap();
                let told = Told::of(&answer).unwrap();
                let rows = answer["rows"].as_array().unwrap();
                parts.push(rows.clone());
                page.take(told, rows.iter().cloned());
            }
            assert_eq!(page.count, here.len() + there.iter().map(|rows| rows.len()).sum::<usize>());
            for part in parts {
                let length: usize = part.iter().map(|row| said(row).len() + 1).sum();
                assert!(length <= PAGE_CHARS || part.len() == 1, "a page of {length}");
            }
            let last = page.pages();
            let address = |row: &Value| row["session"].as_str().unwrap().to_owned();
            pages.push(page.items.iter().map(address).collect());
            if pages.len() == last {
                return pages;
            }
        }
    }

    fn addresses(computers: &[&[Value]]) -> Vec<String> {
        let rows = computers.iter().flat_map(|rows| rows.iter());
        rows.map(|row| row["session"].as_str().unwrap().to_owned()).collect()
    }

    /// The pages' addresses, each computer's together.
    fn by_computer(pages: &[Vec<String>], computers: &[&[Value]]) -> Vec<String> {
        let own = |rows: &&[Value]| {
            let own = addresses(&[rows]);
            pages.iter().flatten().filter(|id| own.contains(id)).cloned().collect::<Vec<_>>()
        };
        let found = computers.iter().flat_map(own).collect::<Vec<_>>();
        assert_eq!(found.len(), pages.concat().len());
        found
    }

    /// Every session on every computer is on exactly one page, in order, however many there are
    /// (an answer once held another computer's 40 latest at most).
    #[test]
    fn pages_reach_every_session_on_every_computer_once() {
        let rows = |computer: &str, count: usize, title: &str| -> Vec<Value> {
            (1..=count).map(|n| session(computer, n, title)).collect()
        };
        let (here, lab) = (rows("here", 30, "Local work"), rows("lab", 130, "Remote work"));
        let wide = rows("wide", 70, &"Rename \"every\" 職場 ".repeat(12));
        let computers: [&[Value]; 3] = [&here, &lab, &wide];
        let all = walked(&here, &computers[1..], json!({"all": true}));
        assert_eq!(by_computer(&all, &computers), addresses(&computers));
        assert!(all.len() > 3);
        // One that doesn't answer moves none of the others' rows.
        let without = walked(&here, &[&wide], json!({"all": true}));
        let still = |pages: &[Vec<String>]| {
            let kept = |page: &Vec<String>| page.iter().filter(|id| !id.starts_with("ses_lab")).cloned().collect::<Vec<_>>();
            pages.iter().map(kept).filter(|page| !page.is_empty()).collect::<Vec<_>>()
        };
        assert_eq!(still(&all), without);
        // The same again: pages don't move while the list doesn't.
        assert_eq!(walked(&here, &computers[1..], json!({"all": true})), all);
        // With none here, and where a computer has none.
        assert_eq!(walked(&[], &[&lab], json!({"all": true})).concat(), addresses(&[&lab]));
        assert_eq!(walked(&here, &[&[], &lab], json!({"all": true})).concat(), addresses(&[&here, &lab]));
        // A few fit one page, whichever computers they're on.
        assert_eq!(walked(&here[..3], &[&lab[..3], &wide[..3]], json!({"all": true})).len(), 1);
        // A search looks among all of them: an old one, and more than a page of them.
        assert_eq!(walked(&here, &[&lab], json!({"search": "remote WORK 129"})), [["ses_lab129"]]);
        assert_eq!(walked(&here, &[&lab], json!({"search": "remote work"})).concat(), addresses(&[&lab]));
    }

    /// Where a mail is full before its page is, the next page goes on from the row it stopped at.
    #[test]
    fn a_page_cut_by_its_mail_goes_on_from_there() {
        // (Their lines are short; what a mail carries of each isn't.)
        let rows: Vec<Value> = (1..=90)
            .map(|n| {
                let mut row = session("lab", n, "Deep");
                row["project"] = json!("p".repeat(900));
                row["folder"] = json!("/srv");
                row
            })
            .collect();
        let pages = walked(&[session("here", 1, "Local")], &[&rows], json!({"all": true}));
        assert_eq!(pages.concat()[1..], addresses(&[&rows]));
        assert!(pages[0].len() < 30, "its mail cut it: {}", pages[0].len());
        // One too long for any mail still goes, cut.
        let huge = [session("lab", 1, &"\"x".repeat(20_000)), session("lab", 2, "Next")];
        assert_eq!(walked(&[], &[&huge], json!({"all": true})).concat(), addresses(&[&huge]));
    }

    /// Computers on different versions: an earlier one's answer says nothing of pages, and what
    /// it's asked still has the search it knows.
    #[test]
    fn an_earlier_computers_answer_is_its_latest() {
        assert_eq!(Told::of(&json!({"rows": [session("lab", 1, "Old")]})), None);
        let args = asked(json!({"search": "old", "page": 2})).unwrap().there(Laid::default());
        assert_eq!(args["search"], "old");
        assert_eq!(args.get("all"), None);
    }

    /// An older session is told by what its line says alone.
    #[test]
    fn an_older_session_is_told_short() {
        let mut row = session("lab", 1, "Old");
        row["lastReply"] = json!("Done.");
        assert_eq!(
            short_row(&row),
            json!({"session": "ses_lab1", "title": "Old 1", "folder": "/home/ada/lab",
                "state": "finished", "active": 2, "started": 1, "short": true})
        );
    }
}
