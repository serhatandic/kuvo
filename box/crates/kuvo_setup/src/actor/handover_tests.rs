//! What somebody who asked a member to change the main computer hears.
use super::{super::replication::marketplace_replication_tests::pair, *};

const TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAA";

/// `member` asked its main for `primary` to lead, and waits.
fn asks(member: &mut Owner, main: &str, primary: &str, unlink: Option<bool>) -> oneshot::Receiver<Result<Response, Error>> {
    let (reply, answer) = oneshot::channel();
    member.forwarded_handover = Some(Handover {
        target: main.into(),
        primary: primary.into(),
        epoch: 1,
        token: TOKEN.into(),
        expires: Instant::now() + Duration::from_secs(25),
        submitter: edits::Submitter::Computer,
        unlink,
        reply: HandoverReply::Local(reply),
    });
    answer
}

/// What this member knows by now: `primary` leads.
fn leads(member: &mut Owner, primary: &str, role: Role) {
    let setup = member.link.setup.as_mut().unwrap();
    (setup.position.primary, setup.position.epoch, setup.role) = (primary.into(), 2, role);
}

#[tokio::test]
async fn a_change_that_went_through_is_answered_so_whichever_comes_first() {
    let root = tempfile::tempdir().unwrap();
    let (main, member) = pair(root.path()).await;
    let (mut member, task) = member.owner(None).unwrap();
    let main = main.identity.unwrap().public;
    let (own, other) = (member.own().unwrap().public.clone(), encode(&[7; 32]));
    let id = member.link.setup().unwrap().position.id.clone();
    let said = |token: &str| json!({"kind": "handover-reply", "id": id, "epoch": 1, "proposedEpoch": 1, "token": token,
        "status": 202, "value": {"primary": own, "epoch": 2}});
    let now = tokio::time::Instant::now;

    // It leads already as its main's answer comes: only that one's, to what was asked.
    let mut answer = asks(&mut member, &main, &own, None);
    leads(&mut member, &own, Role::Primary);
    member.receive_authority(&other, &said(TOKEN), now()).await.unwrap();
    member.receive_authority(&main, &said("BBBBBBBBBBBBBBBBBBBBBB"), now()).await.unwrap();
    assert!(answer.try_recv().is_err());
    member.receive_authority(&main, &said(TOKEN), now()).await.unwrap();
    let heard = answer.try_recv().unwrap().unwrap();
    assert_eq!((heard.status, heard.value), (202, json!({"primary": own, "epoch": 2})));

    // It leads, or another does as asked, and that answer never comes.
    for (primary, role) in [(&own, Role::Primary), (&other, Role::Member)] {
        let mut answer = asks(&mut member, &main, primary, Some(false));
        leads(&mut member, primary, role);
        member.answer_changed().await;
        let heard = answer.try_recv().unwrap().unwrap();
        assert_eq!((heard.status, heard.value), (202, json!({"primary": primary, "epoch": 2, "unlinking": true})));
    }

    // Another than the one asked for leads: that's no answer.
    let mut answer = asks(&mut member, &main, &own, None);
    leads(&mut member, &other, Role::Member);
    member.answer_changed().await;
    assert!(answer.try_recv().is_err());
    task.abort();
}
