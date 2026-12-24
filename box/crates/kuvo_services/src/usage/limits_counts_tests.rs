use super::super::super::plan_facts::Facts;
use crate::usage::readings::Source;
use super::*;

const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * EVERY;

fn account() -> Account {
    Account {
        provider: "claude-code".into(),
        service: Provider::Claude,
        account: Some("default".into()),
        label: None,
        identity: Some("abcdefabcdefabcd".into()),
        sign_in: "fixture".into(),
        login: None,
        notice_card: None,
    }
}
fn week(used: f64, read: u64, resets_at: u64) -> Window {
    Window {
        id: "week".into(),
        used,
        minutes: Some(7 * 24 * 60),
        resets_at: Some(resets_at),
        model: None,
        name: None,
        amount: None,
        read,
        source: Source::Usage,
    }
}
fn resets(count: u32, read: Option<u64>, expires: u64) -> Extra {
    Extra::Resets {
        id: "resets".into(),
        name: "Rate Limit Resets".into(),
        count,
        expiries: vec![expires],
        refills: vec![],
        usable: count > 0,
        read,
        knew: BTreeMap::new(),
    }
}
fn after(extra: Extra, signs: &[(&str, u64)]) -> Extra {
    let Extra::Resets { id, name, count, expiries, refills, usable, read, .. } = extra else {
        unreachable!()
    };
    let knew = signs.iter().map(|(by, at)| ((*by).to_owned(), *at)).collect();
    Extra::Resets { id, name, count, expiries, refills, usable, read, knew }
}
fn facts(checked: u64, extras: Vec<Extra>) -> Facts {
    Facts { checked: Some(checked), extras, ..Default::default() }
}

/// This Mac, signed in to one Claude account, which reads its limits but never its resets.
struct Mac {
    _home: tempfile::TempDir,
    service: Service,
    week_ends: u64,
}
impl Mac {
    async fn new(at: u64, others: &[(&str, &str)]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let service = Service::new(
            home.path().to_owned(),
            settings::Service::new(home.path().to_owned(), setup.handle()),
            Default::default(),
            "Mini".into(),
            "mini".into(),
        );
        let roster = others.iter().map(|(key, name)| ((*key).into(), (*name).into())).collect();
        service.peer_roster(&roster, None, at);
        Self { _home: home, service, week_ends: at + 2 * DAY }
    }
    fn reads(&self, used: f64, at: u64) {
        let unreadable = Extra::Unreadable {
            id: "resets".into(),
            name: "Rate Limit Resets".into(),
            message: "In the Keychain".into(),
        };
        self.service
            .observe_facts(
                account(),
                vec![week(used, at, self.week_ends)],
                Some(facts(at, vec![unreadable])),
                at,
            )
            .unwrap();
    }
    /// Mail of another computer: its own reading of the limits, and a count.
    fn hears(&self, key: &str, name: &str, used: f64, checked: u64, count: Extra, at: u64) {
        self.hears_signs(key, name, used, checked, count, BTreeMap::new(), at);
    }
    #[allow(clippy::too_many_arguments)]
    fn hears_signs(
        &self, key: &str, name: &str, used: f64, checked: u64, count: Extra,
        signs: BTreeMap<String, Sign>, at: u64,
    ) {
        let own = account();
        let reading = Reading {
            at,
            accounts: vec![AccountMail {
                provider: own.provider,
                service: own.service,
                account: own.account,
                agent: Some(Provider::Claude),
                identity: own.identity,
                label: None,
                facts: facts(checked, vec![count]),
                windows: vec![week(used, checked, self.week_ends)],
                notices: vec![],
                notice_state: BTreeMap::new(),
                agents_reset: false,
            }],
            ask: false,
            refresh: vec![],
            passive_refresh: false,
            notice_setup: None,
            resets_used: signs,
            count_within: BTreeMap::new(),
        };
        let reading = Reading::from(&reading.wire(), at, None).unwrap();
        self.service.take_peer(key, name, reading, at);
    }
    fn row(&self, at: u64) -> Value {
        self.service.answer(at)["data"]["rows"][0].clone()
    }
    fn resets(&self, at: u64) -> Value {
        let row = self.row(at);
        let given = row["extras"].as_array().unwrap();
        given.iter().find(|e| e["kind"] == "resets").unwrap().clone()
    }
    fn offers(&self, at: u64) -> bool {
        !self.row(at)["card"]["resets"].is_null()
    }
}

/// As it was seen: two other computers still say one is left, both from before it was used.
#[tokio::test]
async fn a_count_from_before_the_week_started_over_is_neither_offered_nor_kept() {
    let at = now();
    let mac = Mac::new(at, &[("linux", "hetzner"), ("windows", "DESKTOP")]).await;
    let expires = at + 5 * DAY;
    mac.reads(0.88, at - 10 * MINUTE);
    mac.hears("windows", "DESKTOP", 0.6, at - DAY, resets(1, Some(at - DAY), expires), at - 9 * MINUTE);
    let before = at - 40 * MINUTE;
    mac.hears("linux", "hetzner", 0.88, before, resets(1, Some(before), expires), at - 8 * MINUTE);
    assert_eq!(mac.resets(at - 7 * MINUTE)["count"], 1);
    assert_eq!(mac.resets(at - 7 * MINUTE)["read"], before, "the newest count");
    assert!(mac.offers(at - 7 * MINUTE));
    assert!(mac.service.peer_count_asks(at - 7 * MINUTE, false).is_empty(), "nothing to ask yet");

    mac.reads(0.0, at);
    assert_eq!(mac.resets(at)["old"], true);
    assert_eq!(mac.resets(at)["usable"], false);
    assert!(!mac.offers(at), "{}", mac.row(at)["card"]);
    // The one whose count is the newest is asked, and only that one.
    let asks = mac.service.peer_count_asks(at, false);
    assert_eq!(asks.keys().collect::<Vec<_>>(), ["linux"]);
    let row = mac.row(at)["id"].as_str().unwrap().to_owned();
    assert_eq!(asks["linux"][&row], EVERY);
    let sign = mac.service.peer_snapshot(None, at).resets_used[&row];

    // An answer to an ask from before it knew says nothing, however late it comes.
    mac.hears("linux", "hetzner", 0.88, before, resets(1, Some(at + 1), expires), at + 1);
    assert!(!mac.offers(at + 1));
    // Its limits are still the earlier ones, its count is new.
    let counted = after(resets(0, Some(at + 2), expires), &[("mini", sign.at)]);
    mac.hears("linux", "hetzner", 0.88, before, counted, at + 2);
    assert_eq!(mac.resets(at + 2)["count"], 0);
    assert!(mac.resets(at + 2)["old"].is_null());
    assert!(!mac.offers(at + 2));
    assert_eq!(mac.row(at + 2)["windows"][0]["used"], 0.0);
    assert!(mac.service.peer_count_asks(at + 3, false).is_empty());
}

/// Two resets, one used: the one left is offered again once it was counted anew.
#[tokio::test]
async fn what_is_left_is_offered_once_it_was_counted_again() {
    let at = now();
    let mac = Mac::new(at, &[("linux", "hetzner")]).await;
    let expires = at + 5 * DAY;
    mac.hears("linux", "hetzner", 0.9, at - MINUTE, resets(2, Some(at - MINUTE), expires), at - MINUTE);
    mac.reads(0.0, at);
    assert!(!mac.offers(at));
    let row = mac.row(at)["id"].as_str().unwrap().to_owned();
    let sign = mac.service.peer_snapshot(None, at).resets_used[&row];
    let counted = after(resets(1, Some(at + 1), expires), &[("mini", sign.at)]);
    mac.hears("linux", "hetzner", 0.9, at - MINUTE, counted, at + 2);
    assert_eq!(mac.resets(at + 2)["count"], 1);
    assert!(mac.offers(at + 2));
}

/// A press asks for a new count too, and nothing is offered from one that got too old.
#[tokio::test]
async fn an_old_count_is_asked_again_and_a_press_asks_at_once() {
    let at = now();
    let mac = Mac::new(at, &[("linux", "hetzner")]).await;
    let expires = at + 5 * DAY;
    mac.hears("linux", "hetzner", 0.4, at, resets(1, Some(at), expires), at);
    mac.reads(0.4, at);
    assert!(mac.service.peer_count_asks(at + MINUTE, false).is_empty());
    mac.service.ask_counts(at + MINUTE - 5);
    let asks = mac.service.peer_count_asks(at + MINUTE, true);
    assert_eq!(asks["linux"].values().collect::<Vec<_>>(), [&5], "as old as the press at most");
    assert!(mac.offers(at + EVERY - 1));
    let late = at + EVERY + MINUTE;
    mac.hears("linux", "hetzner", 0.4, at, resets(1, Some(at), expires), late);
    assert_eq!(mac.service.peer_count_asks(late, false).len(), 1);
    assert!(mac.offers(late), "still offered while it's read again");
    assert!(!mac.offers(at + HOLDS));
}

/// An older Kuvo says no time: its count is taken as old as it can be.
#[tokio::test]
async fn an_older_computers_count_is_as_old_as_it_can_be() {
    let at = now();
    let mac = Mac::new(at, &[("linux", "hetzner")]).await;
    let expires = at + 5 * DAY;
    mac.hears("linux", "hetzner", 0.4, at, resets(1, None, expires), at);
    mac.reads(0.4, at);
    assert!(mac.offers(at));
    assert!(!mac.offers(at + EVERY));
    mac.reads(0.0, at + MINUTE);
    assert!(!mac.offers(at + MINUTE));
}

/// Two computers whose clocks are minutes apart tell each other the same signs again and again:
/// they stay what they were, and the count that knew them is offered on both.
#[tokio::test]
async fn signs_settle_between_clocks_that_differ() {
    let at = now();
    let mac = Mac::new(at, &[("linux", "hetzner")]).await;
    let expires = at + 5 * DAY;
    mac.hears("linux", "hetzner", 0.9, at - MINUTE, resets(2, Some(at - MINUTE), expires), at - MINUTE);
    mac.reads(0.0, at);
    let row = mac.row(at)["id"].as_str().unwrap().to_owned();
    let own = mac.service.peer_snapshot(None, at).resets_used.clone();
    let theirs = Sign { at: at + 7 * MINUTE, sure: true };
    let counted = after(resets(1, Some(at), expires), &[("mini", own[&row].at), ("linux", theirs.at)]);
    for mail in 1..5 {
        let now = at + mail * 1000;
        let signs = BTreeMap::from([(row.clone(), theirs)]);
        mac.hears_signs("linux", "hetzner", 0.0, at, counted.clone(), signs, now);
        assert!(mac.offers(now), "{}", mac.resets(now));
        assert_eq!(mac.service.peer_snapshot(None, now).resets_used, own, "only its own, unchanged");
        assert!(!mac.service.reset_known_since(&row, at + 1001), "nothing new was learned");
    }
}

/// The first of several expired: the others are counted again rather than hidden for an hour.
#[tokio::test]
async fn a_count_is_asked_again_once_its_first_reset_expired() {
    let at = now();
    let mac = Mac::new(at, &[("linux", "hetzner")]).await;
    mac.hears("linux", "hetzner", 0.4, at, resets(2, Some(at), at + 5 * MINUTE), at);
    mac.reads(0.4, at);
    assert!(mac.offers(at + 4 * MINUTE));
    assert!(mac.service.peer_count_asks(at + 4 * MINUTE, false).is_empty());
    assert!(!mac.offers(at + 5 * MINUTE));
    assert_eq!(mac.service.peer_count_asks(at + 5 * MINUTE, false).len(), 1);
}

/// The computer that can count: asked for what it knows to be behind, at most once each time, and
/// a failing maker isn't asked again and again.
#[tokio::test]
async fn a_count_is_read_once_for_each_sign_and_waits_after_a_failure() {
    let at = now();
    let mac = Mac::new(at, &[("other", "Other")]).await;
    let expires = at + 5 * DAY;
    let reads = |count: u32, read: u64| {
        let counted = facts(read, vec![resets(count, Some(read), expires)]);
        mac.service.observe_facts(account(), vec![], Some(counted), read).unwrap();
    };
    reads(2, at);
    let due = |at: u64| mac.service.count_due("claude-code", at);
    assert!(!due(at + MINUTE));
    let row = account().row("mini");
    mac.service.reset_may_be_used(&row, true);
    let used = now() + 1;
    assert!(due(used));
    mac.service.count_tried("claude-code", used);
    assert!(!due(used + MINUTE), "it's being asked, or that failed");
    assert!(due(used + RETRY));
    reads(1, used + RETRY);
    assert!(!due(used + RETRY + 1));
    assert!(!due(used + RETRY + EVERY - MINUTE));
    assert!(due(used + RETRY + EVERY + 1), "hourly while someone looks");
}

/// A service without resets starts its windows over as it likes, and small corrections are none.
#[test]
fn only_a_limit_that_clearly_started_over_early_is_a_sign() {
    let at = 1_800_000_000_000;
    let read = |used: f64, after: u64| week(used, at + after, at + DAY);
    assert!(read(0.88, 0).refilled_early(&read(0.0, 1), None));
    assert!(read(0.88, 0).refilled_early(&read(0.5, 1), None));
    assert!(!read(0.88, 0).refilled_early(&read(0.84, 1), None), "a turn's figure put right");
    assert!(!read(0.88, 0).refilled_early(&read(0.0, DAY), None), "its time had come");
    assert!(!read(0.88, 0).refilled_early(&read(0.0, 2), Some(at + 1)), "one known explains it");
    assert!(read(0.88, 0).refilled_early(&read(0.0, 2), Some(at - 1)));
}

#[test]
fn fewer_resets_mean_one_was_used_unless_it_expired() {
    let at = 1_800_000_000_000;
    let claude = Provider::Claude;
    let before = facts(at, vec![resets(2, Some(at), at + EVERY)]);
    let before = Count::of(&claude, &before).unwrap();
    let fell = |left, read| {
        let after = facts(read, vec![resets(left, Some(read), at + DAY)]);
        Count::of(&claude, &after).unwrap().fell(&before)
    };
    assert!(fell(1, at + MINUTE));
    assert!(!fell(2, at + MINUTE));
    assert!(!fell(1, at + EVERY), "the first one had expired by then");
    assert!(!fell(1, at - MINUTE), "an earlier answer");
}
