//! COMPAT(0.8.0-beta.103): [review 2027-01-26] the copies of a computer on that release, and of a
//! main on it, in the minutes until every computer is updated. It takes whole items where this
//! version sends what changed in them, and counts positions where this one compares checks.
//! (It can't be told what was asked for already. So the main is updated last: one on this version
//! that's gone while others aren't updated could be followed by one that makes a change again whose
//! answer was lost.)
//! It all goes, with each use of `older` and of what's here, once no computer runs that release.

use super::*;

/// How often the main says where it is, as that release does: a change that got lost is asked for then.
pub(super) const SAYING: Duration = Duration::from_secs(60);

/// The computers on that release, each with what it was sent last: the main's count, and the check at it.
#[derive(Default)]
pub(super) struct Followers {
    sent: HashMap<ComputerKey, (u64, String)>,
    said: Option<Instant>,
}

impl Copies {
    /// Whether that computer keeps the queue as that release does.
    fn is_older(&self, key: &ComputerKey) -> bool {
        let view = self.0.peers.view();
        view.advertises(key, FEATURE) && !view.advertises(key, STEPS)
    }

    /// The others on that release, online.
    pub(super) fn older(&self) -> Vec<(ComputerKey, Host)> {
        self.there().into_iter().filter(|(key, _)| self.is_older(key)).collect()
    }

    /// Sends each of them the items that changed, whole, or where the main is: it asks then.
    pub(super) async fn tell_older(&self, main: &mut MainSide, setup: &str, term: u64) -> Result<(), Error> {
        let older = self.older();
        main.older.sent.retain(|key, _| older.iter().any(|(each, _)| each == key));
        if older.is_empty() { return Ok(()); }
        let every = main.older.said.is_none_or(|said| said.elapsed() >= SAYING);
        if every { main.older.said = Some(Instant::now()); }
        let (mark, check, items) = self.counted(setup, term).await?;
        for (key, host) in older {
            let now = (mark.seq, check.clone());
            let before = main.older.sent.insert(key, now.clone());
            if before.as_ref() == Some(&now) && !every { continue; }
            let change = match before.filter(|before| *before != now) {
                Some((base, was)) => self.changes(setup, was).await?.filter(|(_, last)| *last == check).map(|(steps, _)| {
                    let changed: HashSet<&str> = steps.iter().flat_map(|step| step["items"].as_array().into_iter().flatten())
                        .filter_map(|part| part[0].as_str()).collect();
                    let there: Vec<_> = items.iter().filter(|item| changed.contains(item.id.as_str())).cloned().collect();
                    let gone: Vec<_> = changed.iter().filter(|id| !there.iter().any(|item| item.id == **id)).collect();
                    json!({"copy":{"setup":setup,"term":term,"seq":mark.seq,"base":base,"rows":files::item_rows(&there),"gone":gone}})
                }),
                None => None,
            };
            self.send(host, change.filter(|change| self.0.outbox.fits(change))
                .unwrap_or_else(|| json!({"copyAt":{"setup":setup,"term":term,"seq":mark.seq}})));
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
        } else {
            // (What it holds: this main waits only for computers that say it by check.)
            return Ok(field("copyHeld").is_some());
        }
        Ok(true)
    }

    /// The whole queue, where that computer isn't at the main's position.
    async fn give_older(&self, setup: &str, term: u64, to: ComputerKey, at: Position) -> Result<(), Error> {
        let mut main = self.0.main.lock().await;
        self.publish(&mut main, setup, term, Some(to)).await?;
        let (mark, check, items) = self.counted(setup, term).await?;
        let Some(host) = self.host(&to) else { return Ok(()) };
        main.older.sent.insert(to, (mark.seq, check));
        if at == mark.position() {
            self.send(host, json!({"copyAt":{"setup":setup,"term":term,"seq":mark.seq}}));
            return Ok(());
        }
        let pages = files::pages(files::item_rows(&items), PAGE_BYTES);
        let of = pages.len();
        for (page, rows) in pages.into_iter().enumerate() {
            self.send(host.clone(), json!({"copy":{"setup":setup,"term":term,"seq":mark.seq,"page":page,"of":of,"rows":rows}}));
        }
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
        let rows = rows_of(&copy["rows"])?;
        let whole = match (copy["page"].as_u64(), copy["of"].as_u64()) {
            (Some(page), Some(of)) => {
                let mut member = self.0.member.lock().await;
                member.asking.arriving(Instant::now());
                let Some(rows) = member.pages.add(at, page as usize, of as usize, rows) else { return Ok(()) };
                Ok(rows)
            }
            _ => Err((copy["base"].as_u64().unwrap_or_default(), rows, serde_json::from_value::<HashSet<String>>(copy["gone"].clone()).unwrap_or_default())),
        };
        let (held, sender) = (setup.to_owned(), kuvo_wire::keys::encode(&main));
        let taken = self.in_turn(move |copies| {
            let store = &copies.0.store;
            if copies.role() != (Role::Member { setup: held.clone(), main }) { return Ok(None); }
            if let Some(was) = files::checked_main(store)?.filter(|was| was.setup == held) {
                files::step_down(store, held.clone(), sender.clone(), was.position())?;
            }
            let own = files::checked_mark(store)?.filter(|mark| mark.setup == held && mark.main == sender).map(|mark| mark.position());
            if own.is_some_and(|own| own >= at) { return Ok(Some(true)); }
            let rows = match whole {
                Ok(rows) => rows,
                Err((base, rows, gone)) if own == Some((at.0, base)) => {
                    let mut all = files::copy_rows(store)?;
                    all.retain(|row| row.id().is_none_or(|id| !gone.contains(id) && !rows.iter().any(|new| new.id() == Some(id))));
                    all.extend(rows);
                    all
                }
                Err(_) => return Ok(Some(false)),
            };
            files::replace_marked(store, Mark { setup: held, main: sender, term: at.0, seq: at.1, check: String::new() }, rows)?;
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

/// An item as that release keeps it, without what it kept in it for others and for turns: what was
/// asked for in it, and a status that only a turn or a question gave it.
pub(in crate::queue) fn read(mut row: Row) -> Row {
    let chosen = before_turns(&row.item);
    let Some(item) = row.item.as_object_mut() else { return row };
    if let Some(chosen) = chosen { item.insert("status".into(), chosen.into()); }
    item.remove("automaticProgress");
    item.remove("needsYouAutomatically");
    for link in item.get_mut("sessions").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        link.remove("activeTurn");
        link.remove("firstTurn");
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
