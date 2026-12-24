//! A member hears from its main that the lease was renewed, and asks the relay only when that
//! word doesn't settle it.
use super::{marketplace_replication_tests::{lease_relay, pair}, *};
use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};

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
