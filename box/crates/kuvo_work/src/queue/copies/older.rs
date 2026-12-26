//! COMPAT(0.8.0-beta.103): [review 2027-01-26] the copies of a computer on that release, and of a
//! main on it, in the minutes until every computer is updated. It takes whole items where this
//! version sends what changed in them, counts positions where this one compares checks, and keeps in
//! an item what was asked for in it (`Asked`): it can follow this one as the main at any moment.
//! It all goes, with each use of `older` and of what's here, once no computer runs that release.

use super::*;
use std::collections::VecDeque;

/// How often the main says where it is, as that release does: a change that got lost is asked for then.
pub(super) const SAYING: Duration = Duration::from_secs(60);

/// The computers on that release, each with what it was sent last: the main's count, and the check at it.
#[derive(Default)]
pub(super) struct Followers {
    sent: HashMap<ComputerKey, (u64, String)>,
    said: Option<Instant>,
    offers: HashMap<ComputerKey, Offer>,
    /// Those further on in the main's count than the main, and what they gave so far of what they hold.
    ahead: HashMap<ComputerKey, Pages<Row>>,
}

impl Followers {
    /// Whether one of them was sent all of the queue at `check`, and is to say that it holds it.
    pub(super) fn were_sent(&self, check: &str) -> bool {
        self.sent.iter().any(|(key, (_, sent))| sent == check && !self.offers.get(key).is_some_and(Offer::sending))
    }
}

/// How many of the changes others asked for are told to computers on that release.
const ASKED: usize = 500;
/// How many of a computer's it keeps in an item, and one more.
const KEPT: usize = 9;

/// What others asked for lately, as that release knows it: by the full ID, which is kept nowhere else.
#[derive(Default)]
pub(super) struct Asked(VecDeque<(String, By)>);

enum By {
    /// An agent's call, by its operation.
    Tool(String),
    /// A computer's app: that computer, and the ID it was sent under.
    App(String, String),
}

impl Asked {
    fn add(&mut self, id: String, by: By) {
        if self.0.iter().any(|(kept, _)| *kept == id) { return; }
        self.0.push_back((id, by));
        if self.0.len() > ASKED { self.0.pop_front(); }
    }

    /// Rows for that release, each with what was asked for in it lately.
    fn rows(&self, items: &[Arc<super::super::store::Item>], made: &HashMap<String, Vec<String>>) -> Vec<Row> {
        let mut rows = files::item_rows(items);
        for row in &mut rows {
            let Some(ids) = row.id().and_then(|id| made.get(id)) else { continue };
            for (_, by) in self.0.iter().filter(|(id, _)| ids.contains(id)) {
                match by {
                    By::Tool(operation) => row.item["toolReplies"][operation] = json!({"text":"This was done already.","isError":false}),
                    By::App(sender, id) => {
                        let kept = &mut row.item["routeWrites"][sender];
                        let mut all: Vec<Value> = kept.as_array().cloned().unwrap_or_default();
                        all.push(id.as_str().into());
                        // (The newest first: its ID says when it was sent.)
                        all.sort_by(|one, next| next.as_str().cmp(&one.as_str()));
                        all.truncate(KEPT);
                        *kept = all.into();
                    }
                }
            }
        }
        rows
    }
}

/// The whole queue at a position, as that release takes it.
struct WholeQueue {
    copies: Copies,
    setup: String,
    at: Position,
    items: Items,
    made: HashMap<String, Vec<String>>,
}

impl Whole for WholeQueue {
    fn ends(&self) -> Vec<usize> {
        files::item_page_ends(&self.items, PAGE_BYTES)
    }

    fn page(&self, rows: std::ops::Range<usize>, page: usize, of: usize) -> Value {
        let rows = self.copies.asked_rows(&self.items[rows], &self.made);
        json!({"copy":{"setup":self.setup,"term":self.at.0,"seq":self.at.1,"page":page,"of":of,"rows":rows}})
    }
}

impl Copies {
    /// Whether that computer keeps the queue as that release does.
    pub(super) fn is_older(&self, key: &ComputerKey) -> bool {
        let view = self.0.peers.view();
        view.advertises(key, FEATURE) && !view.advertises(key, STEPS)
    }

    /// The others on that release, online.
    pub(super) fn older(&self) -> Vec<(ComputerKey, Host)> {
        self.there().into_iter().filter(|(key, _)| self.is_older(key)).collect()
    }

    /// An agent's call another computer sends, about to be made under this operation.
    pub(in crate::queue) fn asked_by_tool(&self, operation: &str) {
        self.asked(waiting::made_id(operation), By::Tool(operation.into()));
    }

    /// The same for a computer's app.
    pub(in crate::queue) fn asked_by_app(&self, sender: &str, id: &str) {
        self.asked(waiting::made_id(id), By::App(sender.into(), id.into()));
    }

    fn asked(&self, id: String, by: By) {
        self.0.asked.lock().unwrap_or_else(PoisonError::into_inner).add(id, by);
    }

    fn asked_rows(&self, items: &[Arc<super::super::store::Item>], made: &HashMap<String, Vec<String>>) -> Vec<Row> {
        self.0.asked.lock().unwrap_or_else(PoisonError::into_inner).rows(items, made)
    }

    /// Sends each of them the items that changed, whole, or where the main is: it asks then.
    pub(super) async fn tell_older(&self, main: &mut MainSide, setup: &str, term: u64) -> Result<(), Error> {
        let older = self.older();
        main.older.sent.retain(|key, _| older.iter().any(|(each, _)| each == key));
        main.older.offers.retain(|key, _| older.iter().any(|(each, _)| each == key));
        main.older.ahead.retain(|key, _| older.iter().any(|(each, _)| each == key));
        if older.is_empty() { return Ok(()); }
        let every = main.older.said.is_none_or(|said| said.elapsed() >= SAYING);
        if every { main.older.said = Some(Instant::now()); }
        let (mark, check, items) = self.counted(setup, term).await?;
        let made = self.blocking(files::main_queue).await?.map(|(_, _, made)| made).unwrap_or_default();
        for (key, host) in older {
            let now = (mark.seq, check.clone());
            let before = main.older.sent.insert(key, now.clone());
            if before.as_ref() == Some(&now) && !every { continue; }
            let change = match before.filter(|before| *before != now) {
                Some((base, was)) => self.changes(setup, was, false).await?.filter(|(_, last)| *last == check).map(|(steps, _)| {
                    let changed: HashSet<&str> = steps.iter().flat_map(|step| step["items"].as_array().into_iter().flatten())
                        .filter_map(|part| part[0].as_str()).collect();
                    let there: Vec<_> = items.iter().filter(|item| changed.contains(item.id.as_str())).cloned().collect();
                    let gone: Vec<_> = changed.iter().filter(|id| !there.iter().any(|item| item.id == **id)).collect();
                    json!({"copy":{"setup":setup,"term":term,"seq":mark.seq,"base":base,"rows":self.asked_rows(&there, &made),"gone":gone}})
                }),
                None => None,
            };
            self.send(host, change.filter(|change| self.0.outbox.fits(change))
                .unwrap_or_else(|| at_words(setup, mark.position())));
        }
        Ok(())
    }

    /// Mail of that release; true where it was.
    pub(super) async fn from_older(&self, role: &Role, setup: &str, from: ComputerKey, queue: &Value) -> Result<bool, Error> {
        let field = |name: &str| queue.get(name).filter(|value| value["setup"] == setup);
        let from_main = matches!(role, Role::Member { main, .. } if *main == from);
        if let Some(copy) = field("copy") {
            if from_main { self.take_older(setup, from, copy).await?; }
        } else if let Some(at) = field("copyAt") {
            if from_main {
                let mut member = self.0.member.lock().await;
                member.in_setup(setup);
                if member.skip(from, None, position(at)) { return Ok(true); }
                member.refused = None;
            }
            let held = setup.to_owned();
            let own = self.blocking(files::checked_mark).await?
                .filter(|mark| mark.setup == held && mark.main == kuvo_wire::keys::encode(&from)).map(|mark| mark.position());
            if from_main && own.is_none_or(|own| position(at).is_some_and(|at| own < at)) {
                self.ask(setup, from, None).await?;
            } else if from_main {
                self.0.member.lock().await.asking.answered(from);
            }
        } else if let Some(ask) = field("copyAsk") {
            if let Role::Main { term, .. } = role && self.ready(setup, *term) {
                self.give_older(setup, *term, from, position(ask).unwrap_or_default()).await?;
            }
        } else if let Some(held) = field("copyHeld") {
            let mut main = self.0.main.lock().await;
            let sent = main.older.sent.get(&from).filter(|(seq, _)| held["seq"] == *seq && held["term"] == main.term).map(|(_, check)| check.clone());
            if matches!(role, Role::Main { .. }) && let Some(check) = sent {
                main.held = check.clone();
                let _ = self.0.held.send(check);
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Where that computer is further on in this term's count than the main (`at`), it holds what the
    /// main doesn't: the main was put back to an earlier day, or began with no list. It's asked for it
    /// all. False: it isn't.
    pub(super) async fn older_ahead(&self, setup: &str, term: u64, from: ComputerKey, at: Position) -> Result<bool, Error> {
        if !self.is_older(&from) || !self.ready(setup, term) { return Ok(false); }
        let mut main = self.0.main.lock().await;
        if at.0 != term || at.1 <= self.counted(setup, term).await?.0.seq { return Ok(false); }
        if main.older.ahead.entry(from).or_default().refused(at) { return Ok(true); }
        self.send_to(&from, json!({"copyGive":{"setup":setup,"term":term}}));
        Ok(true)
    }

    /// What it holds: each item is kept as it changed last, the main counts on past it, and it gets the
    /// queue that makes.
    pub(super) async fn given_by_older(&self, setup: &str, from: ComputerKey, given: &Value) -> Result<(), Error> {
        let Role::Main { setup: of, term } = self.role() else { return Ok(()) };
        let Some(at) = position(&given["has"]).filter(|at| at.0 == term && of == setup) else { return Ok(()) };
        {
            let mut main = self.0.main.lock().await;
            let Some(pages) = main.older.ahead.get_mut(&from) else { return Ok(()) };
            let (page, of) = (given["page"].as_u64().unwrap_or(0) as usize, given["of"].as_u64().unwrap_or(1) as usize);
            let Some(rows) = pages.add(at, page, of, rows_of(&given["rows"])?).map_err(|error| self.list_limit(error))? else { return Ok(()) };
            main.older.ahead.remove(&from);
            let held = setup.to_owned();
            self.in_turn(move |copies| {
                let store = &copies.0.store;
                if copies.role() != (Role::Main { setup: held.clone(), term }) || !copies.ready(&held, term) { return Ok(()); }
                store.change(|| {
                    files::merge_own(store, rows)?;
                    let Some(mark) = files::checked_main(store)?.filter(|mark| mark.seq < at.1) else { return Ok(()) };
                    files::write_main(store, &MainMark { seq: at.1, ..mark })
                })
            }).await?;
        }
        self.give_older(setup, term, from, at).await
    }

    /// The whole queue, where that computer isn't at the main's position.
    async fn give_older(&self, setup: &str, term: u64, to: ComputerKey, at: Position) -> Result<(), Error> {
        if self.older_ahead(setup, term, to, at).await? { return Ok(()); }
        let mut main = self.0.main.lock().await;
        self.publish(&mut main, setup, term, Some(to)).await?;
        let Some(host) = self.host(&to) else { return Ok(()) };
        // (What it asks from is answered already, by the pages on their way and what goes after them.)
        let from = format!("{}.{}", at.0, at.1);
        let Some((mark, items, made)) = self.blocking(files::main_queue).await?
            .filter(|(mark, ..)| mark.setup == setup && mark.term == term) else { return Ok(()) };
        if main.older.offers.get(&to).is_some_and(|offer| offer.answers(&from, mark.position())) { return Ok(()); }
        main.older.sent.insert(to, (mark.seq, mark.checked(&items)));
        if at == mark.position() {
            self.send(host, at_words(setup, at));
            return Ok(());
        }
        let (offer, sent) = Offer::new(&from, mark.position());
        let whole = WholeQueue { copies: self.clone(), setup: setup.into(), at: mark.position(), items, made };
        self.0.outbox.post(host, Post::Whole(Arc::new(whole), sent));
        main.older.offers.insert(to, offer);
        Ok(())
    }

    /// Asks a main on that release for what this copy lacks. False: the main isn't on it.
    pub(super) async fn asked_older(&self, setup: &str, main: ComputerKey) -> Result<bool, Error> {
        if !self.is_older(&main) { return Ok(false); }
        let at = self.blocking(files::checked_mark).await?
            .filter(|mark| mark.setup == setup && mark.main == kuvo_wire::keys::encode(&main))
            .map_or((0, 0), |mark| mark.position());
        self.send_to(&main, json!({"copyAsk":{"setup":setup,"term":at.0,"seq":at.1}}));
        Ok(true)
    }

    /// Takes in what a main on that release sent: the items it changed, or a page of all of them.
    async fn take_older(&self, setup: &str, main: ComputerKey, copy: &Value) -> Result<(), Error> {
        let Some(at) = position(copy) else { return Ok(()) };
        let mut member = self.0.member.lock().await;
        member.in_setup(setup);
        if member.skip(main, None, Some(at)) { return Ok(()); }
        let rows = rows_of(&copy["rows"])?;
        let whole = match (copy["page"].as_u64(), copy["of"].as_u64()) {
            (Some(page), Some(of)) => {
                let held = Holds { at, check: String::new() };
                let Some(rows) = member.page(main, held, page as usize, of as usize, rows).map_err(|error| self.list_limit(error))? else { return Ok(()) };
                Ok(rows)
            }
            _ => Err((copy["base"].as_u64().unwrap_or_default(), rows, serde_json::from_value::<Vec<String>>(copy["gone"].clone()).unwrap_or_default())),
        };
        member.refused = None;
        drop(member);
        let (held, sender) = (setup.to_owned(), kuvo_wire::keys::encode(&main));
        let taken = self.in_turn(move |copies| {
            let store = &copies.0.store;
            if copies.role() != (Role::Member { setup: held.clone(), main }) { return Ok(None); }
            if let Some(was) = files::checked_main(store)?.filter(|was| was.setup == held) {
                files::step_down(store, held.clone(), sender.clone(), was.position())?;
            }
            let own = files::checked_mark(store)?.filter(|mark| mark.setup == held && mark.main == sender).map(|mark| mark.position());
            if own.is_some_and(|own| own >= at) { return Ok(Some(true)); }
            let mark = Mark { setup: held, main: sender, term: at.0, seq: at.1, check: String::new() };
            match whole {
                Ok(rows) => files::replace_marked(store, mark, rows)?,
                Err((base, rows, gone)) if own == Some((at.0, base)) => files::apply_marked(store, mark, rows, &gone)?,
                Err(_) => return Ok(Some(false)),
            }
            Ok(Some(true))
        }).await?;
        match taken {
            None => {}
            Some(true) => {
                self.0.moved.send_replace(());
                self.0.member.lock().await.asking.answered(main);
                self.send_to(&main, json!({"copyHeld":{"setup":setup,"term":at.0,"seq":at.1}}));
            }
            Some(false) => self.ask(setup, main, None).await?,
        }
        Ok(())
    }
}

/// Where the main is. (One that's further on says so.)
fn at_words(setup: &str, at: Position) -> Value {
    json!({"copyAt":{"setup":setup,"term":at.0,"seq":at.1,"check":true}})
}

const MORE: [&str; 5] = ["automaticProgress", "needsYouAutomatically", "toolReplies", "routeWrites", "creationReceipt"];
const MORE_IN_LINK: [&str; 2] = ["activeTurn", "firstTurn"];

/// Whether an item has something in it that only that release keeps there.
pub(in crate::queue) fn kept_more(item: &kuvo_store::format::Fields) -> bool {
    MORE.iter().any(|name| item.contains_key(*name))
        || item.get("sessions").and_then(Value::as_array).is_some_and(|links| links.iter().any(|link| MORE_IN_LINK.iter().any(|name| link.get(name).is_some())))
}

/// An item as that release keeps it, without what it kept in it for others and for turns: what was
/// asked for in it, and a status that only a turn or a question gave it.
pub(in crate::queue) fn read(mut row: Row) -> Row {
    if !row.item.as_object().is_some_and(kept_more) { return row; }
    let chosen = before_turns(&row.item);
    let Some(item) = row.item.as_object_mut() else { return row };
    if let Some(chosen) = chosen { item.insert("status".into(), chosen.into()); }
    item.remove("automaticProgress");
    item.remove("needsYouAutomatically");
    for link in item.get_mut("sessions").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        for name in MORE_IN_LINK { link.remove(name); }
    }
    let replies = item.remove("toolReplies");
    let writes = item.remove("routeWrites");
    item.remove("creationReceipt");
    let replies = replies.iter().filter_map(Value::as_object).flat_map(|replies| replies.keys().map(String::as_str));
    let writes = writes.iter().filter_map(Value::as_object).flat_map(|senders| senders.values())
        .filter_map(Value::as_array).flatten().filter_map(Value::as_str);
    row.made.extend(replies.chain(writes).map(waiting::made_id));
    row
}

/// The status somebody gave it, where a turn or a question moved it since, as that release would have
/// given it back. None: what it has is somebody's.
fn before_turns(item: &Value) -> Option<String> {
    const CHOSEN: [&str; 3] = ["todo", "backlog", "waiting"];
    let status = item["status"].as_str().filter(|_| item["removed"].is_null())?;
    let asked = status == "needs-you" && !item["needsYouAutomatically"].is_null();
    if status != "in-progress" && !asked { return None; }
    let moved = item["events"].as_array().into_iter().flatten().rev().find(|event| event["kind"] == "moved" && event["from"] != event["to"]);
    let start = &item["automaticProgress"];
    let last = start.get("lastMove").unwrap_or(start);
    // (A later move was somebody's choice.)
    let automatic = start.is_object() && moved.is_none_or(|event| event["at"] == last["at"] && event["by"]["session"] == last["session"]
        && event["from"] == last["from"] && event["to"] == last["to"]);
    let chosen = |from: &Value| from.as_str().filter(|from| CHOSEN.contains(from)).map(str::to_owned);
    if automatic && let Some(from) = chosen(&start["from"]) { return Some(from); }
    asked.then(|| moved.filter(|event| event["to"] == "needs-you").and_then(|event| chosen(&event["from"])).unwrap_or_else(|| "in-progress".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_items_status_is_the_one_somebody_gave_it() {
        let moved = |from: &str, to: &str, at: i64| json!({"kind":"moved","from":from,"to":to,"at":at,"by":{"session":"ses_one"}});
        let start = |from: &str, at: i64| json!({"from":from,"to":"in-progress","session":"ses_one","at":at});
        let item = |status: &str, events: Vec<Value>, more: Value| {
            let mut item = json!({"id":format!("wqi_{}", "a".repeat(20)),"title":"Sow","status":status,"events":events,
                "sessions":[{"session":"ses_one","since":1,"activeTurn":{"running":true},"firstTurn":true}],"toolReplies":{"op-1":{"text":"Done."}}});
            item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            item
        };
        let asks = |extra: Value| { let mut both = json!({"needsYouAutomatically":["ses_one"]}); both.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone()); both };
        for (item, status) in [
            (item("in-progress", vec![moved("todo", "in-progress", 5)], json!({"automaticProgress":start("todo", 5)})), "todo"),
            // Its line is out of the history already.
            (item("in-progress", vec![], json!({"automaticProgress":start("waiting", 5)})), "waiting"),
            // Somebody moved it later, or by themselves.
            (item("in-progress", vec![moved("todo", "in-progress", 5), moved("waiting", "in-progress", 9)], json!({"automaticProgress":start("todo", 5)})), "in-progress"),
            (item("in-progress", vec![moved("todo", "in-progress", 5)], json!({})), "in-progress"),
            (item("needs-you", vec![moved("backlog", "needs-you", 5)], asks(json!({}))), "backlog"),
            (item("needs-you", vec![moved("in-progress", "needs-you", 5)], asks(json!({}))), "in-progress"),
            (item("needs-you", vec![moved("todo", "needs-you", 5)], json!({})), "needs-you"),
            (item("done", vec![moved("todo", "in-progress", 5)], json!({"automaticProgress":start("todo", 5)})), "done"),
        ] {
            let row = read(Row::new("usr_you", item));
            assert_eq!(row.item["status"], status, "{}", row.item);
            assert_eq!(row.made, [waiting::made_id("op-1")]);
            for name in ["automaticProgress", "needsYouAutomatically", "toolReplies"] { assert!(row.item.get(name).is_none(), "{name}"); }
            assert_eq!(row.item["sessions"], json!([{"session":"ses_one","since":1}]));
        }
    }
}
