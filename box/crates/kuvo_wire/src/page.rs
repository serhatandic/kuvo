//! A conversation's newest page, read again and again while someone follows it: whoever has the
//! page from before names it, and gets only the rows (and the blocks of a row) that changed since.
//!
//! In the answer's `data`, `[from, to]` stands for those rows of the page named by `since`, the
//! last one included, and `{"of": n, "row": {…}}` for its row `n` with other fields, whose
//! `content` may hold `[from, to]` for blocks of that row's content.

use std::collections::VecDeque;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub mod output;
mod words;
pub use words::{Turn, Words, checked, restore_tool, reuse, reuse_for_app};

/// The longest page anyone puts together.
pub const MOST: usize = 64 * 1024 * 1024;
/// How many pages are remembered, by their rows' digests only (some kilobytes each), and how many
/// of one conversation: a busy one never takes the place of another's.
const REMEMBERED: usize = 256;
const OF_EACH: usize = 8;

type Print = [u8; 16];

fn print(value: &Value) -> Print {
    let digest = Sha256::digest(value.to_string());
    std::array::from_fn(|n| digest[n])
}

/// What a page of these rows is called: its reader can tell by it that it has the same.
fn name(rows: impl Iterator<Item = Print>) -> String {
    let mut name = Sha256::new();
    rows.for_each(|row| name.update(row));
    name.finalize()[..12].iter().map(|byte| format!("{byte:02x}")).collect()
}

struct Row {
    id: Value,
    whole: Print,
    blocks: Vec<Print>,
}

impl Row {
    fn of(row: &Value) -> Self {
        let blocks = row["content"].as_array().map_or_else(Vec::new, |blocks| blocks.iter().map(print).collect());
        Self { id: row["id"].clone(), whole: print(row), blocks }
    }
}

/// A page given out: whose conversation's, its name and its rows.
struct Remembered {
    of: String,
    name: String,
    rows: Vec<Row>,
}

/// The pages lately given out, so the next answer can leave out what its reader has.
#[derive(Default)]
pub struct Given(VecDeque<Remembered>);

impl Given {
    /// Names `answer`'s page (`page`), conversation `of`'s, and where `since` names one remembered, leaves out what
    /// that one has. Any other is answered whole.
    pub fn answer(&mut self, answer: &mut Value, of: &str, since: &str) {
        let Some(data) = answer.get_mut("data").and_then(Value::as_array_mut) else { return };
        let rows: Vec<Row> = data.iter().map(Row::of).collect();
        let name = name(rows.iter().map(|row| row.whole));
        let before = self.0.iter().find(|page| page.name == since).map(|page| &page.rows);
        if let Some(before) = before {
            let mut changed = Vec::new();
            for (row, value) in rows.iter().zip(data.drain(..)) {
                match before.iter().position(|had| had.whole == row.whole) {
                    Some(at) => again(&mut changed, at),
                    None => changed.push(changed_row(before, row, value)),
                }
            }
            *data = changed;
            answer["since"] = since.into();
        }
        answer["page"] = name.clone().into();
        self.0.retain(|page| page.name != name || page.of != of);
        self.0.push_back(Remembered { of: of.into(), name, rows });
        let first = if self.0.iter().filter(|page| page.of == of).count() > OF_EACH {
            self.0.iter().position(|page| page.of == of)
        } else {
            (self.0.len() > REMEMBERED).then_some(0)
        };
        first.and_then(|first| self.0.remove(first));
    }
}

/// Item `at` of the page before, joined with the ones just ahead of it where they go on.
fn again(items: &mut Vec<Value>, at: usize) {
    if let Some(Value::Array(range)) = items.last_mut()
        && range[1].as_u64().is_some_and(|last| last + 1 == at as u64)
    {
        range[1] = at.into();
    } else {
        items.push(json!([at, at]));
    }
}

fn changed_row(before: &[Row], row: &Row, mut value: Value) -> Value {
    let had = before.iter().enumerate().find(|(_, had)| !had.id.is_null() && had.id == row.id);
    let Some((of, had)) = had.filter(|(_, had)| row.blocks.iter().any(|block| had.blocks.contains(block))) else {
        return value;
    };
    if let Some(content) = value["content"].as_array_mut() {
        let mut changed = Vec::new();
        for (block, value) in row.blocks.iter().zip(content.drain(..)) {
            match had.blocks.iter().position(|had| had == block) {
                Some(at) => again(&mut changed, at),
                None => changed.push(value),
            }
        }
        *content = changed;
    }
    json!({"of": of, "row": value})
}

/// A page its reader keeps, to name the next time it reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub name: String,
    /// Its rows as they're written: read back only to go on from, so it takes no more than its size.
    pub rows: String,
}

/// Puts back in `answer` what `had`, the page named when it was asked for, already brought, and
/// checks that it's the page its name says. The page to name next (none from an earlier release,
/// whose answers are whole and unnamed).
pub fn whole(answer: &mut Value, had: Option<&Page>) -> Result<Option<Page>, Missing> {
    whole_with(answer, had, &Words::default())
}

/// Put back words delivered during this turn before checking the page.
pub fn whole_with(answer: &mut Value, had: Option<&Page>, words: &Words) -> Result<Option<Page>, Missing> {
    let Some(fields) = answer.as_object_mut() else { return Ok(None) };
    let (since, named) = (fields.remove("since"), fields.remove("page"));
    let heard = fields.remove("heard") == Some(Value::Bool(true));
    let goes_on = since.is_some() || heard;
    if heard {
        let data = fields.get_mut("data").ok_or(Missing)?;
        words.recover(data)?;
        if since.is_none() && length(data) > MOST { return Err(Missing); }
    }
    if let Some(since) = since {
        let had = had.filter(|had| since == had.name).ok_or(Missing)?;
        let data = fields.get_mut("data").and_then(Value::as_array_mut).ok_or(Missing)?;
        let had: Vec<Value> = serde_json::from_str(&had.rows).map_err(|_| Missing)?;
        let mut left = MOST - 2; // The brackets around the rows.
        *data = put_back(std::mem::take(data), &had, &mut left, Items::Rows)?;
    }
    let rows = fields.get("data").filter(|rows| rows.is_array());
    let page = named.as_ref().and_then(Value::as_str).zip(rows)
        .filter(|(named, rows)| rows.as_array().is_some_and(|rows| name(rows.iter().map(print)) == *named))
        .map(|(name, rows)| Page { name: name.into(), rows: rows.to_string() });
    // Put together wrong, it would be gone on from for good.
    if goes_on && page.is_none() {
        return Err(Missing);
    }
    Ok(page)
}

/// How long `value` is, written.
fn length(value: &Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).map_or(usize::MAX, |()| count.0)
}

enum Items {
    Rows,
    Blocks,
}

/// `left` is how many bytes more the page may take: counted before each is copied, as an answer
/// may name the same long row again and again.
fn put_back(items: Vec<Value>, had: &[Value], left: &mut usize, kind: Items) -> Result<Vec<Value>, Missing> {
    fn take(left: &mut usize, value: &Value, first: bool) -> Result<(), Missing> {
        let comma = usize::from(!first);
        *left = left.checked_sub(comma).and_then(|n| n.checked_sub(length(value))).ok_or(Missing)?;
        Ok(())
    }
    let mut whole = Vec::with_capacity(had.len() + 1);
    for mut item in items {
        match (&item, &kind, item["of"].as_u64()) {
            (Value::Array(range), _, _) => {
                let [Some(from), Some(to)] = [0, 1].map(|n| range.get(n).and_then(Value::as_u64)) else { return Err(Missing) };
                let kept = usize::try_from(from).ok().zip(usize::try_from(to).ok())
                    .and_then(|(from, to)| had.get(from..=to))
                    // (Never more than what was there, however often it's named.)
                    .filter(|kept| whole.len() + kept.len() <= had.len() + MOST_NEW)
                    .ok_or(Missing)?;
                for row in kept {
                    take(left, row, whole.is_empty())?;
                    whole.push(row.clone());
                }
            }
            (_, Items::Rows, Some(of)) if item.get("row").is_some() => {
                let of = usize::try_from(of).map_err(|_| Missing)?;
                let before = had.get(of).and_then(|row| row["content"].as_array()).ok_or(Missing)?;
                let mut row = item["row"].take();
                // Count the row with empty brackets, then each block as it goes back in.
                let blocks = std::mem::take(row["content"].as_array_mut().ok_or(Missing)?);
                take(left, &row, whole.is_empty())?;
                row["content"] = Value::Array(put_back(blocks, before, left, Items::Blocks)?);
                whole.push(row);
            }
            _ => {
                take(left, &item, whole.is_empty())?;
                whole.push(item);
            }
        }
    }
    Ok(whole)
}

/// More rows than a page ever has.
const MOST_NEW: usize = 1000;

/// An answer that leaves out what its reader never had.
#[derive(Debug, PartialEq, Eq)]
pub struct Missing;

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The page leaves out what this reader doesn’t have.")
    }
}

impl std::error::Error for Missing {}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(id: usize, blocks: &[&str]) -> Value {
        let content: Vec<Value> = blocks.iter().map(|text| json!({"type": "text", "text": text})).collect();
        json!({"id": format!("step_{id}"), "type": "assistant", "content": content})
    }

    /// Reads `rows` as someone who has `had`: how long the answer was, and the page then.
    fn read(given: &mut Given, rows: &[Value], had: Option<&Page>) -> (usize, Page) {
        let mut answer = json!({"data": rows, "cursor": {"next": "older"}});
        given.answer(&mut answer, "ses_one", had.map_or("", |had| &had.name));
        let sent = answer.to_string();
        let mut answer: Value = serde_json::from_str(&sent).unwrap();
        let page = whole(&mut answer, had).unwrap().unwrap();
        assert_eq!(answer, json!({"data": rows, "cursor": {"next": "older"}}));
        (sent.len(), page)
    }

    #[test]
    fn a_page_read_again_brings_only_what_changed() {
        let mut given = Given::default();
        let long = "word ".repeat(2000);
        let mut rows: Vec<Value> = (0..100).map(|n| step(n, &[&long, &format!("Step {n}")])).collect();
        let (first, page) = read(&mut given, &rows, None);
        assert!(first > 1_000_000);
        let (same, page) = read(&mut given, &rows, Some(&page));
        assert!(same < 150, "{same}");

        // One more block in the newest step.
        rows[0] = step(0, &[&long, "Step 0", "And more."]);
        let (block, page) = read(&mut given, &rows, Some(&page));
        assert!(block < 300, "{block}");

        // A new step, the oldest left behind, and an older one changed.
        rows.insert(0, step(100, &["New."]));
        rows.pop();
        rows[40] = step(39, &["Marked."]);
        let (moved, _) = read(&mut given, &rows, Some(&page));
        assert!(moved < 500, "{moved}");

        // An edit takes the newest ones out; a page from before the last is still remembered.
        rows.drain(..30);
        let (edited, _) = read(&mut given, &rows, Some(&page));
        assert!(edited < 500, "{edited}");
    }

    /// What an edit, an undo, a branch and a summary do to a page, with two readers of it, each
    /// going on from its own: what each has put together is always the page as it is.
    #[test]
    fn whatever_replaces_its_messages_every_reader_has_the_page_as_it_is() {
        let mut given = Given::default();
        let user = |id: &str, text: &str| json!({"id": id, "type": "user", "text": text});
        let first = vec![step(2, &["Two", "Same", "Same"]), user("b", "Go on"), step(1, &["One"]), user("a", "Start")];
        let (_, one) = read(&mut given, &first, None);
        // The other reads less of it.
        let (_, two) = read(&mut given, &first[..2], None);
        // Your last message edited, its answer written anew under the same id.
        let edited = vec![step(2, &["Same", "Two, again", "Same"]), user("b", "Go on, but shorter"), step(1, &["One"]), user("a", "Start")];
        let (_, one) = read(&mut given, &edited, Some(&one));
        // Undone to the start; then a reply in place of the blocks it had, and one with none.
        let undone = vec![user("a", "Start")];
        let (_, two) = read(&mut given, &undone, Some(&two));
        let mut bare = step(1, &[]);
        bare["content"].take();
        for rows in [undone, vec![step(1, &["Else"]), user("a", "Start")], vec![bare, user("a", "Start")], vec![], first.clone()] {
            read(&mut given, &rows, Some(&one));
            read(&mut given, &rows, Some(&two));
        }
        // A branch has the same rows in a conversation of its own, and goes its own way.
        let (_, branch) = read(&mut given, &first, None);
        let mut on = first.clone();
        on.insert(0, user("c", "Another way"));
        read(&mut given, &on, Some(&branch));
        read(&mut given, &edited, Some(&one));
    }

    /// A quiet conversation's page is still known after any number of a busy one's.
    #[test]
    fn a_busy_conversations_pages_never_take_the_place_of_a_quiet_ones() {
        let mut given = Given::default();
        let page = |given: &mut Given, of: &str, since: &str, rows: Value| {
            let mut answer = json!({"data": rows});
            given.answer(&mut answer, of, since);
            answer
        };
        let quiet = page(&mut given, "ses_quiet", "", json!([step(0, &["Quiet"])]));
        for n in 0..REMEMBERED * 2 {
            page(&mut given, "ses_busy", "", json!([step(n, &["Busy"])]));
        }
        let again = page(&mut given, "ses_quiet", quiet["page"].as_str().unwrap(), json!([step(0, &["Quiet"])]));
        assert_eq!(again["data"], json!([[0, 0]]));
        assert_eq!(given.0.len(), OF_EACH + 1);
        for n in 0..REMEMBERED * 2 {
            page(&mut given, &format!("ses_{n}"), "", json!([]));
        }
        assert_eq!(given.0.len(), REMEMBERED);
    }

    /// A wrong answer within bounds is told by the page's name: never shown, never gone on from.
    #[test]
    fn a_page_put_together_wrong_is_never_taken_for_the_right_one() {
        let mut given = Given::default();
        let rows = [step(0, &["One", "And one"]), step(1, &["Two"])];
        let (_, had) = read(&mut given, &rows, None);
        let changed = [step(2, &["Three"]), step(0, &["One", "And one", "More"]), step(1, &["Two"])];
        let mut right = json!({"data": changed});
        given.answer(&mut right, "ses_one", &had.name);
        assert_eq!(right["data"][1]["row"]["content"][0], json!([0, 1]));
        assert_eq!(right["data"][2], json!([1, 1]));
        assert!(whole(&mut right.clone(), Some(&had)).unwrap().is_some());

        let wrong = |change: &dyn Fn(&mut Value)| {
            let mut answer = right.clone();
            change(&mut answer);
            whole(&mut answer, Some(&had))
        };
        assert_eq!(wrong(&|answer| answer["data"][2] = json!([0, 0])), Err(Missing), "another row");
        assert_eq!(wrong(&|answer| answer["data"][1]["row"]["content"][0] = json!([0, 0])), Err(Missing), "a block left out");
        assert_eq!(wrong(&|answer| answer["data"][0]["content"][0]["text"] = "Else".into()), Err(Missing), "other words");
        assert_eq!(wrong(&|answer| answer["page"] = had.name.clone().into()), Err(Missing), "another name");
        // One that comes whole is what it is, but nothing goes on from it under a wrong name.
        let mut unlike = json!({"data": rows, "page": "another"});
        assert_eq!(whole(&mut unlike, Some(&had)), Ok(None));
        assert_eq!(unlike, json!({"data": rows}));
    }

    #[test]
    fn a_changed_row_that_fits_the_page_needs_no_second_read() {
        let mut given = Given::default();
        let (_, had) = read(&mut given, &[step(0, &["Kept"])], None);
        // One block kept, one new. Together they fit, but the new one wouldn't fit twice.
        let mut answer = json!({"data": [step(0, &["Kept", &"x".repeat(MOST / 2)])]});
        given.answer(&mut answer, "ses_one", &had.name);
        assert_eq!(answer["data"][0]["row"]["content"][0], json!([0, 0]));
        let page = whole(&mut answer, Some(&had)).unwrap().unwrap();
        assert!(page.rows.len() < MOST);
        assert_eq!(answer["data"][0]["content"][1]["text"].as_str().unwrap().len(), MOST / 2);

        // The row and both blocks count, with just enough room down to the last comma.
        let before = [step(0, &["Kept"])];
        let row = step(0, &["Kept", "New"]);
        let delta = changed_row(&[Row::of(&before[0])], &Row::of(&row), row.clone());
        let mut left = length(&row);
        assert_eq!(put_back(vec![delta.clone()], &before, &mut left, Items::Rows), Ok(vec![row.clone()]));
        assert_eq!(left, 0);
        assert_eq!(put_back(vec![delta], &before, &mut { length(&row) - 1 }, Items::Rows), Err(Missing));
    }

    /// A few bytes can name a long row any number of times: it stops at the page's limit.
    #[test]
    fn an_answer_that_names_a_long_row_again_and_again_stops_at_the_pages_limit() {
        let long = [step(0, &[&"x".repeat(MOST / 8)])];
        let mut left = MOST;
        assert_eq!(put_back(vec![json!([0, 0]); 7], &long, &mut left, Items::Rows).map(|rows| rows.len()), Ok(7));
        assert!(left < MOST / 8);
        assert_eq!(put_back(vec![json!([0, 0]); 8], &long, &mut { MOST }, Items::Rows), Err(Missing));
        // The blocks of its rows count towards the same.
        let block = long[0]["content"].as_array().unwrap();
        assert_eq!(put_back(vec![json!([0, 0])], block, &mut left, Items::Blocks), Err(Missing));
    }

    #[test]
    fn a_page_not_remembered_comes_whole_and_nothing_is_guessed() {
        let rows = [step(0, &["One"]), step(1, &["Two"])];
        let (_, page) = read(&mut Given::default(), &rows, None);
        let (_, again) = read(&mut Given::default(), &rows, Some(&page));
        assert_eq!(again, page);

        let mut given = Given::default();
        read(&mut given, &rows, None);
        let mut answer = json!({"data": rows});
        given.answer(&mut answer, "ses_one", &page.name);
        for had in [None, Some(Page { name: "another".into(), ..page.clone() }), Some(Page { rows: "[]".into(), ..page.clone() })] {
            assert_eq!(whole(&mut answer.clone(), had.as_ref()), Err(Missing));
        }
        // An earlier release's answer: whole, with no name to say next time.
        let mut older = json!({"data": rows});
        assert_eq!(whole(&mut older, Some(&page)), Ok(None));
        assert_eq!(older, json!({"data": rows}));
    }
}
