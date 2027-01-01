//! A member hears from its main that the lease was renewed, and asks the relay only when that
//! word doesn't settle it.
use super::{marketplace_replication_tests::{lease_relay, pair}, *};
use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};

#[tokio::test]
async fn erasure_of_a_rental_does_not_let_the_mac_claim_a_renewed_lease() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = pair(root.path()).await;
    let (mut main, task) = main.owner(None).unwrap();
    let holder = member.identity.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    main.link.relay = Some(format!("ws://{}", listener.local_addr().unwrap()));
    main.lease = lease::Client::new(&main.files, &main.link, true).unwrap();
    let (own, sign) = (main.own().unwrap().public.clone(), main.own().unwrap().sign.clone());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let relay = tokio::spawn({
        let calls = calls.clone();
        lease_relay(listener, move |request| {
            let mut calls = calls.lock().unwrap();
            calls.push(request["action"].as_str().unwrap().to_owned());
            if calls.len() == 3 { return json!({"lease":null}); }
            if calls.len() > 3 {
                assert_eq!(request["bootstrap"], true);
                return json!({"lease":{"holder":own,"sign":sign,"term":1,"expires":61000,"high":0},
                    "remaining":60000,"takeoverIn":120000});
            }
            let expires = if calls.len() == 1 { 1000 } else { 2000 };
            json!({"lease":{"holder":holder.public,"sign":holder.sign,"term":2,"expires":expires,"high":0},
                "remaining":0,"takeoverIn":0})
        })
    });
    main.tick().await.unwrap();
    let first = main.handle.main_lapsed_elsewhere().unwrap();
    main.rental_erased(first.clone()).await.unwrap();
    assert!(main.can_write().is_err());
    main.tick().await.unwrap();
    assert!(main.handle.main_lapsed_elsewhere().is_some_and(|next| next != first));
    main.rental_erased(first).await.unwrap();
    assert_eq!(*calls.lock().unwrap(), ["read", "read"]);
    assert!(main.can_write().is_err());
    // A restart can lose both copies of the lease, while the record of erasure survived.
    // The grant in the new relay's first term must still complete the new tip.
    main.lease.seen = None;
    main.tick().await.unwrap();
    assert_eq!(main.link.setup().unwrap().position.epoch, 2);
    assert!(main.can_write().is_ok());
    relay.abort();
    task.abort();
}

#[tokio::test]
async fn a_higher_term_read_back_is_not_a_receipt_for_this_roster_or_number_range() {
    let root = tempfile::tempdir().unwrap();
    let (main, _) = pair(root.path()).await;
    let (mut main, task) = main.owner(None).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    main.link.relay = Some(format!("ws://{}", listener.local_addr().unwrap()));
    main.lease.hold(&main.link);
    let own = main.identity.as_ref().unwrap();
    let (holder, sign) = (own.public.clone(), own.sign.clone());
    let relay = tokio::spawn(lease_relay(listener, move |request| {
        assert_eq!(request["term"], 1);
        json!({"lease":{"holder":holder,"sign":sign,"term":6,"expires":61000,"high":800},
            "remaining":60000,"takeoverIn":120000})
    }));
    let (grant, _) = main.lease.request(&main.files, &main.link, own, Action::Renew, 1, None)
        .await.unwrap().unwrap();
    assert_eq!(grant.number_bounds(), Some((800, 800)));
    assert!(!main.lease.roster_current(&main.link));
    relay.abort();
    task.abort();
}

#[tokio::test]
async fn an_earlier_relay_is_asked_to_raise_the_count_only_once_per_grant() {
    let root = tempfile::tempdir().unwrap();
    let (main, other) = pair(root.path()).await;
    let (mut main, task) = main.owner(None).unwrap();
    let former = other.identity.as_ref().unwrap();
    let mut position = other.link.setup().unwrap().position.clone();
    position.primary = former.public.clone();
    position.epoch = 3;
    let tip = checkpoint::build(&other.files, former, position, None, 8, &other.link).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    main.link.relay = Some(format!("ws://{}", listener.local_addr().unwrap()));
    main.lease.hold(&main.link);
    let (own, sign) = (main.own().unwrap().public.clone(), main.own().unwrap().sign.clone());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let relay = tokio::spawn({
        let requests = requests.clone();
        lease_relay(listener, move |request| {
            let mut requests = requests.lock().unwrap();
            requests.push((request["term"].as_u64().unwrap(), request["termFloor"].as_u64()));
            json!({"lease":{"holder":own,"sign":sign,"term":request["term"],
                "expires":61000 + requests.len(),"high":200},"remaining":60000,"takeoverIn":120000})
        })
    });
    main.take_doc(&former.public, tip.clone()).await.unwrap();
    main.tick().await.unwrap();
    main.take_doc(&former.public, tip).await.unwrap();
    main.tick().await.unwrap();
    assert_eq!(main.pending_tips.len(), 1);
    main.lease.seen.as_mut().unwrap().term = 2;
    main.try_pending_tips().await;
    assert_eq!(*requests.lock().unwrap(), [(1, Some(9)), (1, None), (1, None), (2, Some(9))]);
    relay.abort();
    task.abort();
}

#[tokio::test]
async fn a_relay_behind_the_saved_grant_is_asked_less_often_until_it_catches_up() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = pair(root.path()).await;
    let (mut member, task) = member.owner(None).unwrap();
    let main = main.identity.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    member.link.relay = Some(format!("ws://{}", listener.local_addr().unwrap()));
    member.lease.hold(&member.link);
    member.lease.seen.as_mut().unwrap().term = 2;
    let count = Arc::new(AtomicUsize::new(1));
    let relay = tokio::spawn({
        let count = count.clone();
        lease_relay(listener, move |_| {
            json!({"lease":{"holder":main.public,"sign":main.sign,"term":count.load(Ordering::SeqCst),
                "expires":61000,"high":100},"remaining":60000,"takeoverIn":120000})
        })
    });
    for seconds in [2, 4, 8, 16, 32, 64, 120, 120] {
        let now = Instant::now();
        member.next = Some(now + Duration::from_secs(2));
        assert!(matches!(member.tick().await, Err(Error::Conflict)));
        assert!(member.next.unwrap() >= now + Duration::from_secs(seconds));
        assert_eq!(member.lease.seen.as_ref().unwrap().term, 2);
    }
    count.store(3, Ordering::SeqCst);
    member.tick().await.unwrap();
    assert_eq!(member.lease.seen.as_ref().unwrap().term, 3);
    count.store(1, Ordering::SeqCst);
    assert!(matches!(member.tick().await, Err(Error::Conflict)));
    assert!(member.next.unwrap() <= Instant::now() + Duration::from_secs(2));
    relay.abort();
    task.abort();
}

#[tokio::test]
async fn a_member_only_offers_its_saved_turn_after_the_relay_and_main_have_had_their_time() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = pair(root.path()).await;
    let (mut member, task) = member.owner(None).unwrap();
    let main = main.identity.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    member.link.relay = Some(format!("ws://{}", listener.local_addr().unwrap()));
    member.lease = lease::Client::new(&member.files, &member.link, true).unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let takeover = Arc::new(AtomicUsize::new(120_000));
    let relay = tokio::spawn({
        let (calls, takeover) = (calls.clone(), takeover.clone());
        lease_relay(listener, move |request| {
            let mut calls = calls.lock().unwrap();
            calls.push((request["action"].as_str().unwrap().to_owned(), request["term"].as_u64().unwrap()));
            let first = calls.len() == 1;
            // A relay on the earlier release keeps returning the lower term even to a signed renewal.
            json!({"lease":{"holder":main.public,"sign":main.sign,"term":if first {7} else {1},
                "expires":61000,"high":100},"remaining":if first {60000} else {0},
                "takeoverIn":takeover.load(Ordering::SeqCst)})
        })
    });
    member.tick().await.unwrap();
    for (offset, wait) in [(65_000, 55_000), (120_000, 0), (170_000, 0), (181_000, 0)] {
        takeover.store(wait, Ordering::SeqCst);
        member.files.write("run/test-setup-clock.json", &json!({"offset":offset})).unwrap();
        assert!(matches!(member.tick().await, Err(Error::Conflict)));
        assert_eq!(member.lease.seen.as_ref().unwrap().term, 7);
        assert!(member.can_write().is_err());
        assert!(member.handle.lease_holder().is_none());
        let calls = calls.lock().unwrap();
        if offset < 181_000 {
            assert!(calls.iter().all(|(action, _)| action == "read"));
        } else {
            assert_eq!(calls.last().unwrap(), &("renew".to_string(), 7));
            assert!(member.next.unwrap() > Instant::now() + Duration::from_secs(2));
        }
    }
    task.abort();
    relay.abort();
}

#[tokio::test]
async fn a_blocked_offer_backs_off_but_wakes_for_the_skills() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = pair(root.path()).await;
    let (mut member, task) = member.owner(None).unwrap();
    let main = main.identity.unwrap();
    let relay = after_head_start(&mut member, &main).await;
    let position = member.link.setup().unwrap().position.clone();
    member.link.extra.insert(LATER_MAIN.into(), json!({"setup":position.id,"term":9,"at":lease::wall()}));
    for seconds in [120, 240, 300, 300] {
        let now = Instant::now();
        member.next = Some(now + Duration::from_secs(2));
        assert!(matches!(member.tick().await, Err(Error::Conflict)));
        let wait = member.next.unwrap().duration_since(now);
        assert!((Duration::from_secs(seconds)..Duration::from_secs(seconds + 2)).contains(&wait), "{wait:?}");
    }
    member.link.extra.shift_remove(LATER_MAIN);
    let n = member.link.marketplace_sequence() + 1;
    member.link.extra.insert("marketplaceHead".into(), json!({"setup":position.id,"epoch":position.epoch,"n":n}));
    for (offset, seconds) in [(61_000, 120), (171_000, 10)] {
        member.files.write("run/test-setup-clock.json", &json!({"offset":offset})).unwrap();
        member.next = Some(Instant::now() + Duration::from_secs(2));
        assert!(matches!(member.tick().await, Err(Error::Conflict)));
        let wait = member.next.unwrap().duration_since(Instant::now());
        assert!((Duration::from_secs(seconds - 2)..=Duration::from_secs(seconds)).contains(&wait), "{wait:?}");
    }
    let snapshot = documents::sign(&main.seed, Kind::SetupShared, n, object(json!({
        "id":position.id,"epoch":position.epoch,"marketplaceSnapshot":{"format":1,"apps":[],"skills":[]}
    }))).unwrap();
    member.accept_marketplace_snapshot(json!(snapshot)).await.unwrap();
    assert!(member.next.unwrap() <= Instant::now());
    relay.abort();
    task.abort();
}

#[tokio::test]
async fn a_lost_offer_reply_is_checked_before_the_grant_ends() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = pair(root.path()).await;
    let (mut member, task) = member.owner(None).unwrap();
    let relay = after_head_start(&mut member, main.identity.as_ref().unwrap()).await;
    let retry = Instant::now() + Duration::from_secs(2);
    member.next = Some(retry);
    assert!(matches!(member.tick().await, Err(Error::Relay(_))));
    assert!(member.can_write().is_err());
    assert_eq!(member.next, Some(retry));
    member.tick().await.unwrap();
    assert_eq!(member.lease.seen.as_ref().unwrap().term, 8);
    assert!(member.can_write().is_ok());
    relay.abort();
    task.abort();
}

async fn after_head_start(member: &mut Owner, main: &crate::model::Identity) -> tokio::task::JoinHandle<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    member.link.relay = Some(format!("ws://{}", listener.local_addr().unwrap()));
    member.lease = lease::Client::new(&member.files, &member.link, true).unwrap();
    member.lease.hold(&member.link);
    member.lease.seen.as_mut().unwrap().term = 7;
    let old = json!({"holder":main.public,"sign":main.sign,"term":1,"expires":1,"high":100});
    let own = member.own().unwrap();
    let new = json!({"holder":own.public,"sign":own.sign,"term":8,"expires":61000,"high":300});
    let mut granted = false;
    let relay = tokio::spawn(lease_relay(listener, move |request| {
        if request["action"] == "renew" {
            assert_eq!(request["term"], 7);
            granted = true;
            return json!({"lease":{"term":8}}); // The grant was saved but the reply was incomplete.
        }
        assert_eq!(request["action"], "read");
        if granted { json!({"lease":new,"remaining":58000}) }
        else { json!({"lease":old,"remaining":0,"takeoverIn":0}) }
    }));
    assert!(matches!(member.tick().await, Err(Error::Conflict)));
    member.files.write("run/test-setup-clock.json", &json!({"offset":61000})).unwrap();
    relay
}

#[tokio::test]
async fn an_impossible_checkpoint_cannot_consume_the_remaining_setup_numbers() {
    let root = tempfile::tempdir().unwrap();
    let (main, other) = pair(root.path()).await;
    let (mut main, task) = main.owner(None).unwrap();
    main.lease.hold(&main.link);
    main.lease.seen.as_mut().unwrap().term = 2;
    let former = other.identity.as_ref().unwrap();
    let impossible = documents::MAX_SEQUENCE - 2;
    for (epoch, term) in [(impossible, 1), (2, impossible), (250_000, 1)] {
        let mut position = other.link.setup().unwrap().position.clone();
        position.primary = former.public.clone();
        position.epoch = epoch;
        let tip = checkpoint::build(&other.files, former, position, None, term, &other.link).unwrap();
        let _ = main.take_doc(&former.public, tip).await;
        assert_eq!(main.link.setup().unwrap().position.epoch, if epoch == 250_000 { 250_001 } else { 1 });
        assert!(main.pending_tips.is_empty());
    }
    task.abort();
}

#[tokio::test]
async fn the_holder_passes_a_verified_setup_number_even_after_the_relay_started_at_one() {
    let root = tempfile::tempdir().unwrap();
    let (main, other) = pair(root.path()).await;
    let (mut main, task) = main.owner(None).unwrap();
    let former = other.identity.as_ref().unwrap();
    let tip = |epoch, term| {
        let mut position = other.link.setup().unwrap().position.clone();
        position.primary = former.public.clone();
        position.epoch = epoch;
        checkpoint::build(&other.files, former, position, None, term, &other.link).unwrap()
    };
    main.lease.hold(&main.link);
    main.lease.seen.as_mut().unwrap().term = 2;
    main.lead_as(2).await.unwrap();
    let previous = tip(3, 1);
    main.take_doc(&former.public, previous.clone()).await.unwrap();
    assert_eq!(main.link.setup().unwrap().position.epoch, 4);
    main.take_doc(&former.public, previous).await.unwrap();
    assert_eq!(main.link.setup().unwrap().position.epoch, 4);
    assert_eq!(main.followed_term(), 2);
    assert!(main.can_write().is_ok());
    // The same rule when the certificate arrives first. Its signature
    // alone cannot authorize a new checkpoint.
    let grant = main.lease.seen.take();
    main.take_doc(&former.public, tip(5, 1)).await.unwrap();
    assert_eq!(main.link.setup().unwrap().position.epoch, 4);
    main.lease.seen = grant;
    main.try_pending_tips().await;
    assert_eq!(main.link.setup().unwrap().position.epoch, 6);
    assert!(main.pending_tips.is_empty());

    // A renewal that raced another write gets a conflict. Only the
    // holder's successful retry can advance the setup checkpoint.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    main.link.relay = Some(format!("ws://{}", listener.local_addr().unwrap()));
    let (own, sign) = (main.own().unwrap().public.clone(), main.own().unwrap().sign.clone());
    let mut raced = false;
    let relay = tokio::spawn(lease_relay(listener, move |request| {
        if request["termFloor"].is_null() {
            return json!({"lease":{"holder":own,"sign":sign,"term":2,"expires":60000,"high":200},
                "remaining":60000,"takeoverIn":120000});
        }
        assert_eq!(request["termFloor"], 9);
        if !std::mem::replace(&mut raced, true) { return Value::Null; }
        json!({"raised":true,"lease":{"holder":own,"sign":sign,"term":9,"expires":61000,"high":200},
            "remaining":60000,"takeoverIn":120000})
    }));
    main.tick().await.unwrap();
    let numbers = main.lease.seen.as_ref().unwrap().number_bounds().unwrap();
    main.take_doc(&former.public, tip(7, 8)).await.unwrap();
    assert_eq!(main.link.setup().unwrap().position.epoch, 6);
    // Keep the original grant's reserved range even if the count jumps.
    assert_eq!(main.lease.seen.as_ref().unwrap().number_bounds(), Some(numbers));
    main.try_pending_tips().await;
    assert_eq!(main.link.setup().unwrap().position.epoch, 8);
    assert_eq!(main.followed_term(), 9);
    assert_eq!(main.lease.seen.as_ref().unwrap().number_bounds(), Some(numbers));
    assert!(main.pending_tips.is_empty());
    relay.abort();
    task.abort();
}

#[tokio::test]
async fn a_member_takes_its_mains_word_that_it_is_there_and_leads_only_by_the_relays() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = pair(root.path()).await;
    let (mut member, task) = member.owner(None).unwrap();
    let main = main.identity.unwrap();
    let setup = member.link.setup().unwrap().position.clone();
    let holder = main.public.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    member.link.relay = Some(format!("ws://{}", listener.local_addr().unwrap()));
    member.lease = lease::Client::new(&member.files, &member.link, true).unwrap();
    let lease = |key: &str, sign: &str, term: u64, expires: u64| json!({"holder":key,"sign":sign,"term":term,"expires":expires,"high":0});
    let held = json!({"lease":lease(&holder, &main.sign, 3, 1_060_000),"remaining":60000,"takeoverIn":120000});
    let answers = Arc::new(Mutex::new(held));
    let asked = Arc::new(AtomicUsize::new(0));
    let relay = tokio::spawn({
        let (answers, asked) = (answers.clone(), asked.clone());
        lease_relay(listener, move |request| {
            assert_eq!(request["action"], "read");
            asked.fetch_add(1, Ordering::SeqCst);
            answers.lock().unwrap().clone()
        })
    });
    let at = |member: &Owner, offset: i64| member.files.write("run/test-setup-clock.json", &json!({"offset":offset})).unwrap();
    let word = |term: u64, expires: u64| json!({"kind":"lease-changed","id":setup.id,"epoch":setup.epoch,
        "term":term,"expires":expires,"marketplaceSequence":0});
    let due = |member: &Owner| member.next.is_some_and(|at| at <= Instant::now());

    // Started just now, nothing here says who holds it: the relay is asked, whatever the main says.
    member.next = None;
    member.receive_authority(&holder, &word(3, 1_060_000), tokio::time::Instant::now()).await.unwrap();
    assert!(due(&member) && !member.lease.holds(&member.link));
    member.tick().await.unwrap();
    assert!(member.lease.holds(&member.link) && !due(&member));
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    // For as long as the main says it renewed, the relay isn't asked again, and this computer
    // still knows who's main. Nor can it lead.
    for n in 1..=5 {
        at(&member, n * 40_000);
        member.receive_authority(&holder, &word(3, 1_060_000 + n as u64 * 40_000), tokio::time::Instant::now()).await.unwrap();
        assert!(member.lease.holds(&member.link) && !member.lease.can_promote(member.own().unwrap()));
        assert_eq!(member.handle.lease_holder(), decode_exact::<32>(&holder));
        let wait = member.next.unwrap().duration_since(Instant::now());
        assert!((Duration::from_secs(55)..=Duration::from_secs(60)).contains(&wait), "{wait:?}");
    }
    // One that waited here before it was read counts from when it came.
    let early = tokio::time::Instant::now().checked_sub(Duration::from_secs(20)).unwrap();
    at(&member, 205_000);
    member.receive_authority(&holder, &word(3, 1_265_000), early).await.unwrap();
    let wait = member.next.unwrap().duration_since(Instant::now());
    assert!((Duration::from_secs(35)..=Duration::from_secs(40)).contains(&wait), "{wait:?}");
    at(&member, 210_000);
    member.receive_authority(&holder, &word(3, 1_270_000), tokio::time::Instant::now()).await.unwrap();
    // The same word again changes nothing.
    at(&member, 230_000);
    member.receive_authority(&holder, &word(3, 1_270_000), tokio::time::Instant::now()).await.unwrap();
    assert!(!due(&member));
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    // Silent for a minute, it isn't known to be there. A late word then doesn't settle it.
    at(&member, 271_000);
    assert!(!member.lease.holds(&member.link) && member.handle.lease_holder().is_none());
    member.receive_authority(&holder, &word(3, 1_330_000), tokio::time::Instant::now()).await.unwrap();
    assert!(due(&member) && !member.lease.holds(&member.link));

    // Nor does a word of another grant, or of one this computer hasn't heard of.
    *answers.lock().unwrap() = json!({"lease":lease(&holder, &main.sign, 3, 1_370_000),"remaining":60000,"takeoverIn":120000});
    member.tick().await.unwrap();
    assert!(member.lease.holds(&member.link) && !due(&member));
    member.receive_authority(&holder, &word(4, 1_400_000), tokio::time::Instant::now()).await.unwrap();
    assert!(due(&member));
    // Asked, the relay says it's another's now: the old main's word counts for nothing.
    *answers.lock().unwrap() = json!({"lease":lease(&encode(&[7; 32]), &encode(&[8; 32]), 4, 1_400_000),"remaining":60000,"takeoverIn":120000});
    member.tick().await.unwrap();
    assert!(!member.lease.holds(&member.link));
    member.next = Some(Instant::now() + Duration::from_secs(50));
    member.receive_authority(&holder, &word(3, 1_500_000), tokio::time::Instant::now()).await.unwrap();
    assert!(!member.lease.holds(&member.link));
    member.receive_authority(&holder, &word(4, 1_500_000), tokio::time::Instant::now()).await.unwrap();
    assert!(due(&member) && !member.lease.holds(&member.link));
    relay.abort();
    task.abort();
}
