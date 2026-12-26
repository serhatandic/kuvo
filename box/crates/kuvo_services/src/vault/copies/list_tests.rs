//! A few computers sharing a list, with the signed document and the mail between them in this test's
//! hands: what's lost, withheld, made up or late is up to each test.
use super::*;

const DAY: u64 = 20_000;

struct Computer {
    key: ComputerKey,
    list: List,
    _home: tempfile::TempDir,
}

/// The computers, the document each main signed last, and who is away.
struct Setup {
    computers: Vec<Computer>,
    signed: Value,
    main: usize,
    epoch: u64,
    away: BTreeSet<usize>,
    /// The mail sent, and its bytes.
    sent: (usize, usize),
}

fn item(n: usize) -> Item {
    serde_json::from_value(json!({
        "id": format!("v_{n:022}"), "kind": "login", "name": format!("Shop {n}"), "sites": ["shop.example.test"],
        "fields": ["password"], "username": "sam@example.test", "created": n, "changed": 1, "revision": format!("r{n}"), "fleetSetup": "set_1"
    })).unwrap()
}

fn grant(n: usize, how: How) -> Grant {
    Grant { item: item(n).id, who: Who::Bots { bots: true }, how, at: 1, computer: None }
}

impl Setup {
    fn of(count: usize) -> Self {
        let computers = (0..count).map(|n| {
            let home = tempfile::tempdir().unwrap();
            Computer { key: [n as u8 + 1; 32], list: List::open(home.path(), "set_1").unwrap(), _home: home }
        }).collect();
        Self { computers, signed: Value::Null, main: 0, epoch: 1, away: BTreeSet::new(), sent: (0, 0) }
    }

    fn around(&self, n: usize) -> Around {
        let others: Vec<_> = (0..self.computers.len()).filter(|other| *other != n).collect();
        let there = |other: &usize| !self.away.contains(other) && !self.away.contains(&n);
        Around {
            main: (self.main != n).then(|| self.computers[self.main].key),
            reachable: others.iter().filter(|other| there(other)).map(|other| self.computers[*other].key).collect(),
            all: others.iter().map(|other| self.computers[*other].key).collect(),
        }
    }

    /// The main changes its list, and signs it. Its document isn't told to anyone yet.
    fn change(&mut self, change: impl FnOnce(&mut Catalogue), touched: &[usize]) -> Option<Value> {
        self.change_rows(change, touched.iter().map(|n| item(*n).id).collect())
    }

    fn change_rows(&mut self, change: impl FnOnce(&mut Catalogue), touched: BTreeSet<String>) -> Option<Value> {
        let main = &mut self.computers[self.main];
        let mut next = main.list.catalogue().unwrap().map(|list| (*list).clone()).unwrap_or_default();
        change(&mut next);
        let made = main.list.change(self.epoch, &encode(&main.key), DAY, &next, &touched).unwrap().unwrap();
        self.sign(made.value);
        made.ahead
    }

    fn sign(&mut self, value: Value) {
        self.signed = value;
        self.computers[self.main].list.follow(Signed::read(&self.signed).unwrap()).unwrap();
        assert!(self.computers[self.main].list.whole().unwrap());
    }

    fn add(&mut self, which: std::ops::Range<usize>) -> Option<Value> {
        let touched: Vec<_> = which.clone().collect();
        self.change(|list| {
            list.items.extend(which.clone().map(item));
            list.grants.extend(which.map(|n| grant(n, How::Own)));
        }, &touched)
    }

    /// Everyone who's there hears what's signed, and asks until nobody has more to ask.
    fn share(&mut self, now: Instant) {
        for n in (0..self.computers.len()).filter(|n| !self.away.contains(n)).collect::<Vec<_>>() {
            self.computers[n].list.follow(Signed::read(&self.signed).unwrap()).unwrap();
            for _ in 0..10 {
                let around = self.around(n);
                let asks = self.computers[n].list.asks(&around, now).unwrap();
                for (to, ask) in &asks {
                    self.answer(n, *to, ask);
                }
                if asks.is_empty() {
                    break;
                }
            }
        }
    }

    fn answer(&mut self, n: usize, to: ComputerKey, ask: &Value) {
        let ask: Ask = serde_json::from_value(ask["ask"].clone()).unwrap();
        self.sent.0 += 1;
        for answer in self.computers.iter().find(|computer| computer.key == to).unwrap().list.answers(&ask).unwrap() {
            self.sent.0 += 1;
            self.sent.1 += answer.to_string().len();
            self.hear(n, to, answer);
        }
    }

    fn hear(&mut self, n: usize, from: ComputerKey, answer: Value) {
        let list = &mut self.computers[n].list;
        match answer["kind"].as_str().unwrap() {
            "listRows" => drop(list.given(from, serde_json::from_value(answer["page"].clone()).unwrap()).unwrap()),
            "listWithout" => list.without(from, serde_json::from_value(answer["at"].clone()).unwrap()),
            "listAhead" => drop(list.ahead(answer["change"].clone()).unwrap()),
            other => panic!("{other}"),
        }
    }

    fn has(&mut self, n: usize) -> Vec<String> {
        self.computers[n].list.catalogue().unwrap().map(|list| list.items.iter().map(|item| item.name.clone()).collect()).unwrap_or_default()
    }

    fn how(&mut self, n: usize, login: usize) -> Option<How> {
        self.computers[n].list.catalogue().unwrap()?.grants.iter().find(|grant| grant.item == item(login).id).map(|grant| grant.how)
    }

    fn closed(&self, n: usize, now: Instant) -> Option<Closed> {
        self.computers[n].list.closed(&self.around(n), now).unwrap()
    }

    /// Another computer takes the setup over, the main being gone.
    fn lead(&mut self, n: usize) {
        self.away.insert(self.main);
        (self.main, self.epoch) = (n, self.epoch + 1);
    }

    /// This computer starts again, and reads what's signed.
    fn restart(&mut self, n: usize) {
        let list = List::open(self.computers[n]._home.path(), "set_1").unwrap();
        self.computers[n].list = list;
        self.computers[n].list.follow(Signed::read(&self.signed).unwrap()).unwrap();
    }

    fn sign_again(&mut self, asked: Option<At>) -> bool {
        let main = &mut self.computers[self.main];
        let made = main.list.sign_again(self.epoch, &encode(&main.key), DAY, asked).unwrap();
        made.map(|made| self.sign(made.value)).is_some()
    }

    fn missing(&self, n: usize) -> Vec<Missing> {
        self.computers[n].list.missing().unwrap()
    }

    fn go_back(&mut self) {
        let main = &mut self.computers[self.main];
        let made = main.list.go_back(self.epoch, &encode(&main.key), DAY).unwrap();
        self.sign(made.value);
    }
}

fn later(now: Instant, seconds: u64) -> Instant {
    now + Duration::from_secs(seconds)
}

#[test]
fn a_small_change_comes_with_its_signature_and_costs_no_mail() {
    let now = Instant::now();
    let mut setup = Setup::of(3);
    assert!(setup.add(0..2).is_none());
    setup.share(now);
    // Two in a row, heard of as one.
    setup.change(|list| list.items.retain(|kept| kept.id != item(0).id), &[0]);
    setup.change(|list| list.grants.iter_mut().for_each(|grant| grant.how = How::Ask), &[1]);
    setup.share(now);
    for n in 0..3 {
        assert_eq!(setup.has(n), ["Shop 1"]);
        assert!(setup.how(n, 1) == Some(How::Ask));
    }
    assert_eq!(setup.sent, (0, 0));
    assert!(setup.signed.to_string().len() < 2_500, "{}", setup.signed);
}

#[test]
fn a_large_change_goes_ahead_and_one_that_missed_it_gets_only_what_differs() {
    let now = Instant::now();
    let mut setup = Setup::of(3);
    let ahead = setup.add(0..5_000).unwrap();
    // One gets it before it's signed, and one after.
    let main = setup.computers[0].key;
    setup.hear(1, main, ahead.clone());
    assert!(setup.has(1).is_empty(), "it counts once it's signed");
    setup.away.insert(2);
    setup.share(now);
    assert_eq!(setup.has(1).len(), 5_000);
    let signed = Signed::read(&setup.signed).unwrap();
    setup.computers[2].list.follow(signed).unwrap();
    setup.hear(2, main, ahead);
    assert_eq!(setup.has(2).len(), 5_000);
    assert_eq!(setup.sent, (0, 0));

    // It's away for more changes than the document carries.
    for n in 0..20 {
        setup.change(|list| list.items[n].name = format!("Garden {n}"), &[n]);
    }
    setup.away.clear();
    setup.share(now);
    assert!(setup.has(2).contains(&"Garden 7".to_owned()));
    assert!(setup.sent.0 <= 4 && setup.sent.1 < 400_000, "{:?}", setup.sent);
    assert!(setup.computers[2].list.whole().unwrap());
}

#[test]
fn a_new_computer_gets_the_whole_list_in_pages_from_whoever_has_it() {
    let now = Instant::now();
    let mut setup = Setup::of(3);
    setup.away.insert(2);
    for n in 0..3 {
        setup.add(n * 4_000..(n + 1) * 4_000);
        setup.share(later(now, n as u64 * 20));
    }
    // The main is gone; the new one has never seen the list.
    setup.away = [0].into();
    setup.share(later(now, 100));
    assert_eq!(setup.has(2).len(), 12_000);
    assert!(setup.sent.0 >= 4, "{:?}", setup.sent);
}

#[test]
fn an_oversize_answer_is_reported_once_and_waits_for_a_new_list() {
    let now = Instant::now();
    let mut setup = Setup::of(2);
    setup.add(0..30);
    let around = setup.around(1);
    setup.computers[1].list.follow(Signed::read(&setup.signed).unwrap()).unwrap();
    let (from, ask) = setup.computers[1].list.asks(&around, later(now, 20)).unwrap().remove(0);
    let ask: Ask = serde_json::from_value(ask["ask"].clone()).unwrap();
    let mut answer = setup.computers[0].list.answers(&ask).unwrap().remove(0);
    answer["page"]["of"] = json!(MOST_PAGES + 1);
    let page = || serde_json::from_value(answer["page"].clone()).unwrap();
    let list = &mut setup.computers[1].list;
    assert!(list.given(from, page()).is_err());
    assert!(!list.given(from, page()).unwrap());
    assert!(list.asks(&around, later(now, 60)).unwrap().is_empty());
    assert!(list.closed(&around, later(now, 60)).unwrap().is_some());
    setup.add(30..31);
    setup.share(later(now, 120));
    assert_eq!(setup.has(1).len(), 31);
}

#[test]
fn an_oversize_answer_leaves_the_other_computers_to_ask() {
    let now = Instant::now();
    let mut setup = Setup::of(3);
    setup.away.insert(2);
    setup.add(0..30);
    setup.share(later(now, 20));
    assert_eq!(setup.has(1).len(), 30);
    setup.away.clear();
    let around = setup.around(2);
    setup.computers[2].list.follow(Signed::read(&setup.signed).unwrap()).unwrap();
    let (from, ask) = setup.computers[2].list.asks(&around, later(now, 20)).unwrap().remove(0);
    assert_eq!(from, setup.computers[0].key);
    let ask: Ask = serde_json::from_value(ask["ask"].clone()).unwrap();
    let mut answer = setup.computers[0].list.answers(&ask).unwrap().remove(0);
    answer["page"]["of"] = json!(MOST_PAGES + 1);
    let page = serde_json::from_value(answer["page"].clone()).unwrap();
    assert!(setup.computers[2].list.given(from, page).is_err());
    assert!(setup.computers[2].list.closed(&around, later(now, 21)).unwrap().is_some());
    let next = setup.computers[2].list.asks(&around, later(now, 21)).unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].0, setup.computers[1].key);
    setup.answer(2, next[0].0, &next[0].1);
    assert_eq!(setup.has(2).len(), 30);
}

#[test]
fn rows_a_member_made_up_or_left_out_are_never_taken() {
    let now = Instant::now();
    let mut setup = Setup::of(3);
    setup.add(0..30);
    setup.away.insert(2);
    setup.share(later(now, 25));
    // The third knows of it from the document alone, and only the second can be asked.
    setup.away = [0].into();
    setup.computers[2].list.follow(Signed::read(&setup.signed).unwrap()).unwrap();
    let around = setup.around(2);
    let liar = setup.computers[1].key;
    for (at, lie) in [(0, "wider"), (20, "fewer")] {
        let (to, ask) = setup.computers[2].list.asks(&around, later(now, at)).unwrap().remove(0);
        assert_eq!(to, liar);
        let ask: Ask = serde_json::from_value(ask["ask"].clone()).unwrap();
        let mut answer = setup.computers[1].list.answers(&ask).unwrap().remove(0);
        let rows = answer["page"]["rows"].as_object_mut().unwrap();
        let id = item(7).id;
        match lie {
            "wider" => rows[&id]["grants"][0]["who"] = json!({ "everyone": true }),
            _ => drop(rows.remove(&id)),
        }
        setup.hear(2, liar, answer);
        assert!(setup.has(2).is_empty(), "{lie}");
    }
    // It isn't believed again for this list: nobody else has it, so it's closed.
    assert!(setup.computers[2].list.asks(&around, later(now, 60)).unwrap().is_empty());
    assert!(setup.closed(2, later(now, 1)).is_some_and(|closed| closed.has(&item(7).id)));
    // Rows nobody asked for, or of another list, change nothing.
    let page = json!({ "kind": "listRows", "page": { "at": [9, 9], "groups": [1], "page": 0, "of": 1, "rows": {} } });
    setup.hear(2, liar, page);
    // Its main comes back, and gives them.
    setup.away.clear();
    setup.share(later(now, 80));
    assert_eq!(setup.has(2).len(), 30);
    assert!(setup.closed(2, later(now, 81)).is_none());
}

#[test]
fn what_changed_is_closed_once_nobody_can_give_it_and_not_before() {
    let now = Instant::now();
    let mut setup = Setup::of(3);
    setup.add(0..2_000);
    setup.share(now);
    setup.share(later(now, 25));
    // A change too large for the document, whose mail is lost: 40 logins that ask first now.
    let touched: Vec<_> = (0..40).collect();
    let ahead = setup.change(|list| list.grants.iter_mut().take(40).for_each(|grant| grant.how = How::Ask), &touched);
    assert!(ahead.is_some());
    let signed = Signed::read(&setup.signed).unwrap();
    for n in [1, 2] {
        setup.computers[n].list.follow(signed.clone()).unwrap();
        assert!(setup.closed(n, later(now, 12)).is_none(), "the main is there: it's on its way");
    }
    setup.away.insert(0);
    assert!(setup.closed(1, later(now, 12)).is_none(), "the other may have it");
    let start = Instant::now();
    setup.share(later(start, 15));
    let closed = setup.closed(1, later(start, 16)).expect("neither has it");
    assert!(closed.has(&item(3).id));
    assert!((0..2_000).any(|n| !closed.has(&item(n).id)), "only the groups that changed");
    assert!(setup.how(1, 3) == Some(How::Own), "the last whole list is still there");
    // One that never answers doesn't keep it open.
    let mut silent = Setup::of(3);
    silent.add(0..1);
    silent.share(now);
    silent.add(1..300);
    silent.away.insert(0);
    silent.computers[1].list.follow(Signed::read(&silent.signed).unwrap()).unwrap();
    assert!(silent.closed(1, later(Instant::now(), 5)).is_none());
    assert!(silent.closed(1, later(Instant::now(), 31)).is_some());
}

/// The rows of the last change never left the old main: the new one goes on from the last whole list,
/// with a higher number, and nothing is wider than it was.
#[test]
fn a_new_main_without_the_last_rows_goes_back_and_what_changed_asks_first() {
    let now = Instant::now();
    let mut setup = Setup::of(3);
    setup.add(0..500);
    setup.share(later(now, 25));
    let touched: Vec<_> = (0..500).step_by(10).collect();
    setup.change(|list| {
        list.grants.retain(|grant| grant.item != item(0).id);
        list.items.extend((500..550).map(item));
    }, &touched.iter().copied().chain(500..550).collect::<Vec<_>>());
    // Then a small one: it's in the document.
    setup.change(|list| list.items.retain(|kept| kept.id != item(77).id), &[77]);
    let lost = Signed::read(&setup.signed).unwrap().head;
    setup.lead(1);
    let start = Instant::now();
    let signed = Signed::read(&setup.signed).unwrap();
    setup.computers[1].list.follow(signed).unwrap();
    assert!(!setup.computers[1].list.goes_back(&setup.around(1), start), "the third may have them");
    setup.share(later(start, 15));
    assert!(setup.computers[1].list.goes_back(&setup.around(1), later(start, 15)));
    setup.go_back();
    setup.share(later(start, 30));
    let next = Signed::read(&setup.signed).unwrap().head;
    assert!(next.at.0 == 2 && next.at.1 == lost.at.1 + 1);
    for n in [1, 2] {
        assert!(setup.computers[n].list.whole().unwrap());
        assert_eq!(setup.has(n).len(), 499);
        assert!(!setup.has(n).contains(&"Shop 77".to_owned()), "a removal the document still told of");
        assert!(setup.how(n, 0) == Some(How::Ask), "its permission was taken away, and nobody knows");
        assert!(setup.closed(n, later(start, 31)).is_none());
    }
    // The old main comes back: its document is older, and what it alone had is found.
    setup.away.clear();
    setup.share(later(start, 60));
    assert!(setup.computers[0].list.whole().unwrap());
    let missing = setup.computers[0].list.missing().unwrap();
    assert!((500..550).all(|n| missing.iter().any(|missing| missing.row.id == item(n).id && missing.why == vault_list::Why::Lost)));
    assert!(missing.iter().any(|missing| missing.row.id == item(0).id && matches!(missing.why, vault_list::Why::Since(_))));
    // What it signed before never counts again.
    let mut old = json!(lost);
    (old["by"], old["recent"]) = (json!("x"), json!([]));
    assert!(!setup.computers[2].list.follow(Signed::read(&old).unwrap()).unwrap());
    assert!(setup.computers[2].list.whole().unwrap());
}

#[test]
fn a_new_main_waits_ten_minutes_for_one_that_may_have_the_rows_and_a_new_computer_waits_for_all() {
    let mut setup = Setup::of(3);
    setup.add(0..500);
    setup.away.insert(2);
    setup.share(Instant::now());
    setup.share(later(Instant::now(), 25));
    setup.add(500..900);
    setup.lead(1);
    setup.computers[1].list.follow(Signed::read(&setup.signed).unwrap()).unwrap();
    let start = Instant::now();
    let around = setup.around(1);
    assert!(!setup.computers[1].list.goes_back(&around, later(start, 590)));
    assert!(setup.computers[1].list.goes_back(&around, later(start, 601)));
    // The third has never had a list: it doesn't start an empty one while the others are away.
    setup.away = [0, 1].into();
    (setup.main, setup.epoch) = (2, 3);
    setup.computers[2].list.follow(Signed::read(&setup.signed).unwrap()).unwrap();
    let around = setup.around(2);
    assert!(!setup.computers[2].list.goes_back(&around, later(start, 100_000)));
}

/// A computer that was away takes over with the list it has, signs nothing new, and gives the setup
/// back: its document is from before the last list of the one it's given to.
#[test]
fn a_list_later_than_the_documents_is_signed_again_above_it() {
    for leads_again in [true, false] {
        let now = Instant::now();
        let mut setup = Setup::of(2);
        setup.add(0..3);
        setup.share(now);
        let old = setup.signed.clone();
        setup.away.insert(1);
        setup.change(|list| list.grants.retain(|grant| grant.item != item(0).id), &[0]);
        setup.add(3..5);
        let last = Signed::read(&setup.signed).unwrap().head;
        setup.lead(1);
        setup.signed = old;
        setup.away.clear();
        assert!(!setup.sign_again(None), "nobody said there's more");
        setup.restart(0);
        assert!(setup.computers[0].list.older());
        assert_eq!(setup.has(0).len(), 5);
        if leads_again {
            (setup.main, setup.epoch) = (0, 3);
            assert!(setup.sign_again(None));
            setup.restart(0);
            setup.add(5..6);
            setup.share(later(now, 30));
            assert_eq!((setup.has(0).len(), setup.has(1).len()), (6, 6));
            assert!(setup.how(1, 0).is_none(), "its permission is gone there too");
        } else {
            let asked = Some(setup.computers[0].list.last());
            assert!(setup.sign_again(asked) && !setup.sign_again(asked), "once");
            setup.share(later(now, 30));
            let mut missing = setup.missing(0);
            missing.sort_by(|a, b| a.row.cmp(&b.row));
            assert_eq!(missing.iter().map(|missing| (missing.row.id.clone(), missing.why == Why::Lost)).collect::<Vec<_>>(), [(item(0).id, false), (item(3).id, true), (item(4).id, true)]);
        }
        assert!(Signed::read(&setup.signed).unwrap().head.at > last.at);
        assert!(!setup.computers[0].list.older() && (0..2).all(|n| setup.computers[n].list.whole().unwrap()));
    }
}

#[test]
fn a_pause_counts_though_rows_from_before_it_are_missing() {
    let now = Instant::now();
    let mut setup = Setup::of(2);
    setup.add(0..100);
    setup.share(later(now, 25));
    let pause = |paused: bool| move |list: &mut Catalogue| {
        list.paused_all = paused;
        list.pause_versions.insert("all".into(), format!("p{paused}"));
    };
    // (An import's rows are lost on their way.)
    setup.add(100..200);
    setup.change_rows(pause(true), ["all".to_owned()].into());
    let signed = Signed::read(&setup.signed).unwrap();
    setup.computers[1].list.follow(signed).unwrap();
    let list = setup.computers[1].list.catalogue().unwrap().unwrap();
    assert!(setup.computers[1].list.missing_rows() && list.items.len() == 100);
    assert!(list.paused_all && list.pause_versions["all"] == "ptrue");
    setup.change_rows(pause(false), ["all".to_owned()].into());
    let signed = Signed::read(&setup.signed).unwrap();
    setup.computers[1].list.follow(signed).unwrap();
    assert!(!setup.computers[1].list.catalogue().unwrap().unwrap().paused_all);
    setup.share(later(now, 30));
    assert_eq!(setup.has(1).len(), 200);
}

/// The old main and the main now never both had what one of them says: a pause counts, and a login
/// comes back no wider than the last list anyone signed.
#[test]
fn what_only_one_computer_still_has_comes_back_as_strict_as_it_was_or_stricter() {
    let now = Instant::now();
    let mut setup = Setup::of(3);
    setup.add(0..10);
    setup.share(later(now, 30));
    assert_eq!(setup.has(2).len(), 10);
    // Only the second gets these, and nobody the next: whoever could use them no longer may. (Both
    // are more than the document tells of.)
    setup.away.insert(2);
    setup.change_rows(|list| {
        list.items.extend((10..20).map(item));
        list.grants.extend((10..20).map(|n| grant(n, How::Own)));
        list.paused_items.insert(item(10).id, "Paused by you.".into());
        list.paused_bots.insert("bot_a".into(), "Paused by you.".into());
    }, (10..20).map(|n| item(n).id).chain(["bot:bot_a".into()]).collect());
    setup.share(later(now, 60));
    assert_eq!(setup.has(1).len(), 20);
    setup.away.insert(1);
    let touched: Vec<_> = (0..80).collect();
    setup.change(|list| {
        list.grants.clear();
        list.items.extend((20..80).map(item));
    }, &touched);
    setup.lead(2);
    setup.away.remove(&2);
    setup.computers[2].list.follow(Signed::read(&setup.signed).unwrap()).unwrap();
    setup.go_back();
    setup.away.remove(&1);
    setup.share(later(now, 90));
    assert!(setup.has(1).len() == 10 && setup.computers[1].list.whole().unwrap());
    let missing = setup.missing(1);
    let row = |id: &str| missing.iter().find(|missing| missing.row.id == id).unwrap();
    let bot = row("bot:bot_a");
    assert!(bot.why == Why::Lost && !bot.last);
    assert!(rows::late(&bot.row, None).is_some_and(|late| late.paused.is_some()));
    let login = row(&item(10).id);
    let back = rows::lost(&login.row.json, login.last).unwrap();
    assert!(back.paused.is_some() && back.grants.len() == 1 && back.grants[0].how == How::Ask);
    // The old main had the last list: what it says is as it was.
    setup.away.clear();
    setup.share(later(now, 120));
    let missing = setup.missing(0);
    let row = |id: &str| missing.iter().find(|missing| missing.row.id == id).unwrap();
    assert!(row(&item(30).id).last && rows::lost(&row(&item(10).id).row.json, true).unwrap().grants.is_empty());
}

/// Stopped between keeping a change and signing it: the next start goes by the document.
#[test]
fn a_main_stopped_before_or_after_signing_goes_by_what_was_signed() {
    for was_signed in [false, true] {
        let mut setup = Setup::of(1);
        setup.add(0..3);
        let main = &mut setup.computers[0];
        let mut next = (*main.list.catalogue().unwrap().unwrap()).clone();
        next.items.pop();
        let made = main.list.change(1, "main", DAY, &next, &[item(2).id].into()).unwrap().unwrap();
        main.list = List::open(main._home.path(), "set_1").unwrap();
        let document = if was_signed { &made.value } else { &setup.signed };
        main.list.follow(Signed::read(document).unwrap()).unwrap();
        assert!(main.list.whole().unwrap());
        assert_eq!(setup.has(0).len(), if was_signed { 2 } else { 3 });
        setup.computers[0].list.change(1, "main", DAY, &next, &[item(2).id].into()).unwrap();
    }
}

/// A list from a beta's setup document comes over whole, or the document's stays.
#[test]
fn a_list_from_the_document_comes_over_as_it_is() {
    let mut old = Catalogue::default();
    old.items = (0..2_000).rev().map(item).collect();
    old.grants = (0..2_000).map(|n| grant(n, if n % 2 == 0 { How::Own } else { How::Ask })).collect();
    old.paused_items.insert(item(4).id, "Paused by you.".into());
    old.pause_versions.insert(PauseTarget::Item(item(4).id).key(), "p1".into());
    old.paused_bots.insert("bot_a".into(), "Paused by you.".into());
    let mut setup = Setup::of(2);
    let made = setup.computers[0].list.first(1, "main", &old).unwrap();
    assert!(setup.has(0).is_empty(), "not before it's signed");
    setup.sign(made.value);
    assert_eq!(setup.has(0).len(), 2_000);
    assert!(setup.computers[0].list.first(1, "main", &old).is_err(), "once");
    // The other one had it in the document too: it needs no mail.
    let signed = Signed::read(&setup.signed).unwrap();
    assert!(!setup.computers[1].list.follow(signed).unwrap());
    assert!(setup.computers[1].list.wants_the_documents());
    assert!(!setup.computers[1].list.from_document(&Catalogue::default()).unwrap());
    assert!(!setup.computers[1].list.wants_the_documents(), "one that isn't it is tried once");
    assert!(setup.computers[1].list.from_document(&old).unwrap());
    assert_eq!((setup.has(1).len(), setup.sent), (2_000, (0, 0)));
    assert!(setup.how(1, 3) == Some(How::Ask) && setup.computers[1].list.catalogue().unwrap().unwrap().paused_items.contains_key(&item(4).id));
}

/// A computer that was away as the list moved leads the setup, and moves the old one again: what
/// changed since the first time is found, and nothing else.
#[test]
fn a_list_thats_moved_twice_keeps_what_was_said_in_between() {
    let mut old = Catalogue::default();
    old.items = (0..100).map(item).collect();
    old.grants = (0..100).map(|n| grant(n, How::Own)).collect();
    let mut setup = Setup::of(2);
    let made = setup.computers[0].list.first(1, "one", &old).unwrap();
    setup.sign(made.value);
    setup.change(|list| list.remove(&item(3).id), &[3]);
    setup.change(|list| list.items[4].name = "Garden".into(), &[5]);
    setup.change(|list| list.items[5].revision = Some("newer".into()), &[6]);
    setup.lead(1);
    let made = setup.computers[1].list.first(2, "two", &old).unwrap();
    setup.sign(made.value);
    setup.away.clear();
    setup.share(later(Instant::now(), 25));
    assert!(setup.has(0).len() == 100 && setup.computers[0].list.whole().unwrap());
    let mut missing = setup.missing(0);
    missing.sort_by(|a, b| a.row.cmp(&b.row));
    assert_eq!(missing.iter().map(|missing| missing.row.id.clone()).collect::<Vec<_>>(), [3, 5, 6].map(|n| item(n).id));
    for missing in &missing {
        assert_eq!(missing.why, Why::Since(At::default()));
        assert!(rows::late(&missing.row, Some(At::default())).is_some());
        assert!(setup.computers[1].list.older_than(&missing.row.id, At(1, 2), None).unwrap());
    }
}

#[test]
fn a_main_put_back_to_an_earlier_day_signs_above_what_the_others_have_and_loses_none_of_it() {
    // Told by the others' list, or by the setup's own values; the last with a single change since.
    for (told, since, more) in [(false, 2, 0), (true, 2, 0), (true, 1, 0), (true, 2, 6)] {
        put_back(told, since, more);
    }
}

/// `more`: how often it went on by itself after that, past the number the others have.
fn put_back(told: bool, since: usize, more: usize) {
    let now = Instant::now();
    let mut setup = Setup::of(2);
    setup.add(0..3);
    setup.share(now);
    // A backup of the main as it was then.
    let (backup, old) = (tempfile::tempdir().unwrap(), setup.signed.clone());
    let lists = |home: &std::path::Path| home.join(vault_list::FOLDER);
    let copy = |from: &std::path::Path, to: &std::path::Path| {
        std::fs::create_dir_all(lists(to)).unwrap();
        for entry in std::fs::read_dir(lists(from)).unwrap().flatten() {
            std::fs::copy(entry.path(), lists(to).join(entry.file_name())).unwrap();
        }
    };
    let elsewhere = tempfile::tempdir().unwrap();
    let away = |setup: &mut Setup| setup.computers[0].list = List::open(elsewhere.path(), "set_1").unwrap();
    away(&mut setup);
    copy(setup.computers[0]._home.path(), backup.path());
    setup.restart(0);
    if since == 2 {
        setup.add(3..5);
    }
    setup.change(|list| list.grants.retain(|grant| grant.item != item(0).id), &[0]);
    setup.share(now);
    let last = setup.computers[1].list.last();

    away(&mut setup);
    std::fs::remove_dir_all(lists(setup.computers[0]._home.path())).unwrap();
    copy(backup.path(), setup.computers[0]._home.path());
    setup.signed = old;
    setup.restart(0);
    setup.computers[1].list.follow(Signed::read(&setup.signed).unwrap()).unwrap();
    assert!(setup.computers[1].list.older() && setup.has(0).len() == 3);
    setup.away.insert(1);
    for n in 0..more {
        setup.add(10 + n..11 + n);
    }
    setup.away.clear();
    if told {
        let main = &mut setup.computers[0];
        let made = main.list.sign_apart(1, &encode(&main.key), DAY, last).unwrap().unwrap();
        setup.sign(made.value);
    } else {
        assert!(!setup.sign_again(Some(At(1, u64::MAX))), "no such number");
        assert!(setup.sign_again(Some(last)) && !setup.sign_again(Some(last)), "once");
    }
    setup.share(later(now, 30));
    assert!(!setup.computers[1].list.older() && setup.computers[1].list.whole().unwrap());
    assert_eq!(setup.has(1).len(), 3 + more);
    // What was said since goes to it again.
    let mut missing: Vec<_> = setup.missing(1).into_iter().map(|missing| (missing.row.id, missing.why == Why::Lost)).collect();
    missing.sort();
    let all = [(item(0).id, false), (item(3).id, true), (item(4).id, true)];
    assert_eq!(missing, all[..if since == 2 { 3 } else { 1 }]);
}

#[test]
fn a_large_change_isnt_asked_for_while_its_on_its_way_though_the_one_before_was_missing_too() {
    let mut setup = Setup::of(2);
    let around = setup.around(1);
    assert!(setup.add(0..5_000).is_some());
    let earlier = Signed::read(&setup.signed).unwrap();
    setup.add(5_000..10_000);
    let latest = Signed::read(&setup.signed).unwrap();

    let list = &mut setup.computers[1].list;
    list.follow(earlier).unwrap();
    // Age only the first signature. The second must start its own wait.
    let first = list.behind.as_mut().unwrap();
    let start = first.signed - Duration::from_secs(1);
    first.signed = start;
    first.since = start;
    assert!(list.asks(&around, start).unwrap().is_empty());

    list.follow(latest).unwrap();
    let behind = list.behind.as_ref().unwrap();
    assert_eq!(behind.since, start, "the first change is still missing");
    assert!(behind.signed > start);
    let retry = behind.signed + ASKING_AGAIN;
    assert!(list.asks(&around, retry - Duration::from_millis(1)).unwrap().is_empty(), "this one was only just signed");
    assert_eq!(list.asks(&around, retry).unwrap().len(), 1);
}
