//! A computer joins only once somebody approved it, and only that computer.
use super::super::replication::marketplace_replication_tests::pair;
use super::*;
use crate::model::{Identity, Link};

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
    assert_eq!(answer.status, 200, "{}", answer.value);
    assert!(!setup.join(&token, &workshop).await, "a computer that was unlinked let another one in");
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

#[tokio::test]
async fn of_two_computers_with_the_token_of_one_ssh_add_only_the_first_joins() {
    let mut setup = Setup::new().await;
    let answer = setup.main.issue_ssh_code(Submitter::Computer).await.unwrap();
    let (code, _) = installer::Code::read(answer.value["code"].as_str().unwrap()).unwrap();
    let (first, second) = (computer(), computer());
    for confirmed in [false, true] {
        for who in [&first, &second] {
            setup.enroll(&code.token, who, confirmed).await;
        }
    }
    assert!(setup.has(&first));
    assert!(!setup.has(&second));
}
