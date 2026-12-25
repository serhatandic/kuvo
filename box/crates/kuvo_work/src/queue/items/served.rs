//! A real queue at work, for the tests that need one.

use super::*;
use kuvo_peers::{
    devices::Devices, session::ComputerKind, setup_lists::{ResidentPeers, system_clock},
};

/// A queue as a computer without others has it, loaded, and what it needs for as long as it's used.
pub(super) async fn standing(home: &Path) -> (crate::queue::Runtime, impl Sized + use<>) {
    let (queue, registry, kept) = served(home).await;
    (queue, (registry, kept))
}

/// `standing`, and the routes it answers.
pub(in crate::queue) async fn served(home: &Path) -> (crate::queue::Runtime, Registry, impl Sized + use<>) {
    let setup = kuvo_setup::SetupRuntime::prepare(home, "Test".into(), false, None)
        .await.unwrap().start_resident(None).unwrap();
    let bootstrap = Devices::load(home, "Test".into(), ComputerKind::Machine).await.unwrap();
    let peers = ResidentPeers::start(home, bootstrap.roster, None, None, Arc::new(system_clock)).await.unwrap();
    let accepted = setup.handle();
    let owners = ownership::Handle::new(peers.reader(), None, bootstrap.devices, move || accepted.ownership_state());
    let memory = kuvo_peers::memory_read::Handle::new(peers.reader(), None, || None);
    let mut registry = Registry::new();
    let engine = Engine::new(home.to_owned(), Default::default()).unwrap();
    let sessions = engine.register(&mut registry);
    let queue = crate::queue::register(&mut registry, home, sessions, engine, setup.handle(),
        crate::queue::Network { peers: peers.reader(), relay: None, owners, memory }).await.unwrap();
    queue.load(Default::default()).await.unwrap();
    (queue, registry, (setup, peers))
}

/// What waits for the main goes on waiting, as while the main is away.
pub(in crate::queue) fn main_away(queue: &crate::queue::Runtime) {
    queue.start_link().0.sending_waiting.store(true, std::sync::atomic::Ordering::Release);
}
