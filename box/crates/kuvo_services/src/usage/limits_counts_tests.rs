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
    }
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
            resets_used: BTreeMap::new(),
            count_after: BTreeMap::new(),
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
    mac.reads(0.88, at - 30 * MINUTE);
    mac.hears("windows", "DESKTOP", 0.6, at - DAY, resets(1, Some(at - DAY), expires), at - 29 * MINUTE);
    let before = at - 40 * MINUTE;
    mac.hears("linux", "hetzner", 0.88, before, resets(1, Some(before), expires), at - 28 * MINUTE);
    assert_eq!(mac.resets(at - 27 * MINUTE)["count"], 1);
    assert_eq!(mac.resets(at - 27 * MINUTE)["read"], before, "the newest count");
    assert!(mac.offers(at - 27 * MINUTE));
    assert!(mac.service.peer_count_asks(at - 27 * MINUTE, false).is_empty(), "nothing to ask yet");

    mac.reads(0.0, at);
    assert_eq!(mac.resets(at)["old"], true);
    assert_eq!(mac.resets(at)["usable"], false);
    assert!(!mac.offers(at), "{}", mac.row(at)["card"]);
    // The one whose count is the newest is asked, and only that one.
    let asks = mac.service.peer_count_asks(at, false);
    assert_eq!(asks.keys().collect::<Vec<_>>(), ["linux"]);
    let row = mac.row(at)["id"].as_str().unwrap().to_owned();
    assert_eq!(asks["linux"][&row], at);

    // Its limits are still the earlier ones, its count is new.
    mac.hears("linux", "hetzner", 0.88, before, resets(0, Some(at + 1), expires), at + 2);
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
    mac.hears("linux", "hetzner", 0.9, at - MINUTE, resets(1, Some(at + 1), expires), at + 2);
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
    assert_eq!(mac.service.peer_count_asks(at + MINUTE, true).len(), 1);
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
