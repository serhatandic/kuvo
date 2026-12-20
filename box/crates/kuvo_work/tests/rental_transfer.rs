// The real project source on a rented computer, reading a pack for a peer.
use kuvo_os::rental::{self, Gate};
use kuvo_peers::project_link::Source;
use kuvo_work::work::{
    WorkSettings,
    placements::{Given, Placements},
};
use std::time::Duration;

#[tokio::test]
async fn project_chunks_count_as_work_and_cannot_cross_standby() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let source = Given(Placements::new(
        home,
        WorkSettings::new(home, &home.join("account"), false),
    ));
    let peer = [7; 32];
    let pack = "a".repeat(64);
    let packs = home.join("box/packs");
    std::fs::create_dir_all(&packs).unwrap();
    std::fs::write(
        packs.join(format!("{pack}.for")),
        kuvo_wire::keys::encode(&peer),
    )
    .unwrap();
    std::fs::write(packs.join(format!("{pack}.tgz")), b"hello").unwrap();

    let gate = Gate::new();
    assert!(rental::activate(gate.clone()));
    gate.authorize(Duration::from_secs(600), 1);
    gate.set_idle(Some(Duration::ZERO));
    let before = std::time::Instant::now();
    assert_eq!(source.chunk(peer, pack.clone(), 0, 2).await.unwrap(), b"he");
    // With a zero window the overdue duration measures time since last work.
    gate.drain(None, |idle| idle <= before.elapsed()).unwrap();
    assert!(source.chunk(peer, pack.clone(), 2, 3).await.is_err());
    gate.authorize(Duration::from_secs(600), 2);
    assert_eq!(source.chunk(peer, pack, 2, 3).await.unwrap(), b"llo");
}
