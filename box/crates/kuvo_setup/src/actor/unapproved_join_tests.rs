//! A computer joins only once somebody approved it, and only that computer.
use super::super::replication::marketplace_replication_tests::pair;
use super::*;
use crate::{model::{Identity, Link}, random};

/// A main, and Desk, a member of its setup.
struct Setup {
    main: Owner,
    desk: String,
    _root: tempfile::TempDir,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Setup {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let (mut main, member) = pair(root.path()).await;
        main.link.relay = Some("wss://relay.example.test".into());
        let desk = member.identity.as_ref().unwrap().public.clone();
        let (mut main, task) = main.owner(None).unwrap();
        main.lease.hold(&main.link);
        Self { main, desk, _root: root, task }
    }

    /// What Desk mails the main to have an invitation for `token`, or to say who it's for. A
    /// computer still on beta.100 never names anybody.
    async fn ask(&mut self, token: &str, approved: Option<&Identity>) {
        let position = self.main.link.setup().unwrap().position.clone();
        let mut input = json!({"invite": hash(token), "credentials": []});
        if let Some(who) = approved {
            input["approved"] = json!(who.public);
        }
        let act = json!({
            "id": format!("wqa_{}", encode(&random::<16>().unwrap())), "at": lease::wall(),
            "area": "addComputer", "method": "POST", "item": "code",
            "body": {"setup": position.id, "epoch": position.epoch, "actor": null, "input": input},
        });
        let desk = self.desk.clone();
        self.main.receive_add_request(&desk, &act).await.unwrap();
        while let Some(ready) = self.main.forwarding.jobs.join_next().await {
            self.main.finish_add_request(ready.unwrap()).await;
        }
        assert!(self.main.link.installer_invites.contains_key(&hash(token)));
    }

    /// One of the two mails with which a computer enrolls: is it welcome, then `confirmed`.
    async fn enroll(&mut self, token: &str, who: &Identity, confirmed: bool) {
        let from = address_of(&who.secret);
        let request = json!({
            "token": token, "nonce": encode(&random::<24>().unwrap()), "address": encode(&from),
            "sign": who.sign, "kind": "machine", "name": "Workshop",
            "activationAckCapable": true, "confirmed": confirmed,
        });
        let key = decode_exact(&who.public).unwrap();
        self.main.receive_installer(from, key, &serde_json::to_vec(&request).unwrap()).await.unwrap();
    }

    async fn join(&mut self, token: &str, who: &Identity) -> bool {
        self.enroll(token, who, false).await;
        self.enroll(token, who, true).await;
        self.has(who)
    }

    fn has(&self, who: &Identity) -> bool {
        self.main.roster().unwrap().boxes.iter().any(|peer| peer.key == who.public)
    }
}

fn computer() -> Identity {
    let fresh = || Some(encode(&random::<32>().unwrap()));
    let mut link = Link::default();
    (link.key, link.sign, link.secret) = (fresh(), fresh(), fresh());
    Identity::read(&link).unwrap()
}

fn token() -> String {
    encode(&random::<24>().unwrap())
}

#[tokio::test]
async fn an_invitation_nobody_approved_adds_no_computer() {
    let mut setup = Setup::new().await;
    let (token, stranger) = (token(), computer());
    setup.ask(&token, None).await;
    assert!(!setup.join(&token, &stranger).await, "a computer nobody approved joined");
    assert_eq!(setup.main.roster().unwrap().boxes.len(), 2);
    assert!(setup.main.link.installer_invites[&hash(&token)].claim.is_none(), "it can still be approved");
}

#[tokio::test]
async fn only_the_approved_computer_joins_and_the_approval_never_changes() {
    let mut setup = Setup::new().await;
    let (token, workshop, stranger) = (token(), computer(), computer());
    setup.ask(&token, None).await;
    setup.ask(&token, Some(&workshop)).await;
    // The answer was lost: asked again it's the same, and nobody else can take its place.
    setup.ask(&token, Some(&workshop)).await;
    setup.ask(&token, Some(&stranger)).await;
    assert!(!setup.join(&token, &stranger).await);
    assert!(setup.join(&token, &workshop).await);
    assert!(!setup.join(&token, &stranger).await, "the code was used");
    // Cut short before it heard: it's let in again as the member it is.
    setup.enroll(&token, &workshop, true).await;
    assert_eq!(setup.main.roster().unwrap().boxes.len(), 3);
}

#[tokio::test]
async fn what_a_computer_approved_ends_when_it_is_unlinked() {
    let mut setup = Setup::new().await;
    let (token, workshop) = (token(), computer());
    setup.ask(&token, Some(&workshop)).await;
    let desk = setup.desk.clone();
    let answer = setup.main.unlink_computer(desk, crate::actor::Unlink::default(), Submitter::Computer).await.unwrap();
    // (There's no relay here to confirm it.)
    assert_eq!((answer.status, &answer.value["removal"]["state"]), (202, &serde_json::json!("saving")), "{}", answer.value);
    assert!(!setup.join(&token, &workshop).await, "a computer that was unlinked let another one in");
}

#[tokio::test]
async fn a_request_and_a_join_racing_a_rental_replacement_have_one_winner() {
    let mut setup = Setup::new().await;
    let (first, second, another, old, replacement) = (token(), token(), token(), computer(), computer());
    setup.ask(&first, Some(&old)).await;
    setup.enroll(&first, &old, false).await;
    assert!(!setup.has(&old));
    setup.ask(&second, Some(&old)).await;
    setup.ask(&another, Some(&replacement)).await;
    setup.main.cancel_rental_offer(&replacement.public, true).await.unwrap();
    for _ in 0..2 {
        let answer = setup.main.cancel_rental_offer(&old.public, false).await.unwrap();
        assert_eq!(answer.value["cancelled"], true);
    }
    // A repeated request from the holder was already on the wire.
    setup.ask(&first, Some(&old)).await;
    assert!(!setup.join(&first, &old).await);
    assert!(!setup.join(&second, &old).await);
    assert!(setup.join(&another, &replacement).await);
    let answer = setup.main.cancel_rental_offer(&replacement.public, false).await.unwrap();
    assert_eq!(answer.value["cancelled"], false);
    assert!(setup.has(&replacement));
}

#[tokio::test]
async fn a_lost_receipt_and_a_removed_destination_cannot_spend_a_place_again() {
    let mut setup = Setup::new().await;
    let (first, late, original, other) = (token(), token(), computer(), computer());
    let place = hash("one checkout place");
    // Two holders can prepare invitations before the first reaches the main.
    for (code, who) in [(&first, &original), (&late, &other)] {
        let approval = crate::installer::Approval::Rental { key: who.public.clone(), place: place.clone() };
        let offer = setup.main.issue_installer_offer(hash(code), crate::seed::source::Consent::None,
            Some(approval), Submitter::Computer).await.unwrap();
        assert_eq!(offer.status, 201);
    }
    assert!(setup.join(&first, &original).await);
    assert!(!setup.join(&late, &other).await);
    let answer = setup.main.unlink_computer(original.public.clone(), crate::actor::Unlink::default(), Submitter::Computer).await.unwrap();
    assert_eq!(answer.status, 202);
    assert!(!setup.has(&original));
    assert!(!setup.join(&late, &other).await);
    assert_eq!(setup.main.cancel_rental_offer(&original.public, false).await.unwrap().value["cancelled"], false);
}

#[tokio::test]
async fn activation_of_the_first_offer_also_closes_the_resumed_claim() {
    let mut setup = Setup::new().await;
    let (first, resumed, guest) = (token(), token(), computer());
    let from = address_of(&guest.secret);
    let key = decode_exact(&guest.public).unwrap();
    let mut request = json!({
        "address": encode(&from), "sign": guest.sign, "kind": "machine", "name": "Sandbox",
        "confirmed": true, "activationAckCapable": true, "waitsForActivation": true,
        "recoveryCommitment": hash("claim"),
    });
    for code in [&first, &resumed] {
        let approval = Approval::Rental { key: guest.public.clone(), place: hash("place") };
        let offer = setup.main.issue_installer_offer(hash(code), Consent::None,
            Some(approval), Submitter::Computer).await.unwrap();
        assert_eq!(offer.status, 201);
        request["token"] = json!(code);
        request["nonce"] = json!(token());
        setup.main.receive_installer(from, key, &serde_json::to_vec(&request).unwrap()).await.unwrap();
        let roster = setup.main.roster().unwrap();
        assert_eq!(installer::recoveries(&setup.main.link, &roster)[&guest.public]["invite"], hash(code));
    }
    request["token"] = json!(first);
    request["nonce"] = json!(token());
    request["activationAck"] = json!(true);
    setup.main.receive_installer(from, key, &serde_json::to_vec(&request).unwrap()).await.unwrap();
    assert_eq!(setup.main.link.installer_invites[&hash(&first)].extra["activated"], true);
    let answer = setup.main.cancel_rental_offer(&guest.public, false).await.unwrap();
    assert_eq!(answer.value["cancelled"], false, "an activated guest can never be replaced");
    assert!(setup.has(&guest));
}

#[tokio::test]
async fn only_a_guest_waiting_for_activation_can_lose_a_provisional_place() {
    for waits in [true, false] {
        let mut setup = Setup::new().await;
        let (code, guest) = (token(), computer());
        let approval = crate::installer::Approval::Rental { key: guest.public.clone(), place: hash("place") };
        let offer = setup.main.issue_installer_offer(hash(&code), crate::seed::source::Consent::None,
            Some(approval), Submitter::Computer).await.unwrap();
        assert_eq!(offer.status, 201);
        let from = address_of(&guest.secret);
        let mut request = json!({
            "token": code, "nonce": encode(&random::<24>().unwrap()), "address": encode(&from),
            "sign": guest.sign, "kind": "machine", "name": "Sandbox", "confirmed": true,
            "activationAckCapable": true, "recoveryCommitment": hash("claim"),
        });
        if waits { request["waitsForActivation"] = json!(true); }
        let key = decode_exact(&guest.public).unwrap();
        setup.main.receive_installer(from, key, &serde_json::to_vec(&request).unwrap()).await.unwrap();
        assert!(setup.has(&guest));
        assert_eq!(setup.main.cancel_rental_offer(&guest.public, true).await.unwrap().value["cancelled"], false);
        for _ in 0..2 {
            let answer = setup.main.cancel_rental_offer(&guest.public, false).await.unwrap();
            assert_eq!(answer.value["cancelled"], waits);
        }
        request["activationAck"] = json!(true);
        setup.main.receive_installer(from, key, &serde_json::to_vec(&request).unwrap()).await.unwrap();
        assert_eq!(setup.has(&guest), !waits);
    }
}

#[tokio::test]
async fn an_approval_ends_when_another_computer_becomes_the_main_one() {
    let mut setup = Setup::new().await;
    let (token, workshop) = (token(), computer());
    setup.ask(&token, Some(&workshop)).await;
    // Main again after a while away: a later term than the one it approved in.
    setup.main.link.installer_invites.get_mut(&hash(&token)).unwrap().epoch += 1;
    assert!(!setup.join(&token, &workshop).await);
}

/// An earlier beta marked the invitation of an SSH add as open to whoever brought it first.
#[test]
fn an_invitation_an_ssh_add_left_lets_nobody_in_and_keeps_the_setup_readable() {
    let left: installer::Invitation = serde_json::from_value(json!({
        "setup": "set_old", "expires": lease::wall() + 60_000, "epoch": 1, "approved": "ssh",
    }))
    .unwrap();
    assert!(left.approved.is_none());
}
