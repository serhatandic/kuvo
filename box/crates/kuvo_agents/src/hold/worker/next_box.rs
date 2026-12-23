//! A holder waits for the next box for as long as one is on its way. Real: the holder; its agent is two
//! channels, and the time is made up.
use super::{stand_in, *};
use kuvo_store::{moving::Moving, starting};

const MINUTE: Duration = Duration::from_secs(60);

/// For how many minutes a holder whose box went keeps its agent, while `happens` goes on in the home.
async fn minutes_kept(happens: impl AsyncFnOnce(PathBuf)) -> u64 {
    let home = tempfile::tempdir().unwrap();
    let run = home.path().join("run");
    let folder = run.join("agents/hold");
    kuvo_store::files::private_folder(&folder).unwrap();
    let (mut state, agent, mut heard, _agents) = stand_in::unserved(&folder);
    let listener = endpoint(home.path(), "0123456789ab").unwrap().bind().unwrap();
    let from = Instant::now();
    tokio::select! {
        served = state.serve(listener, agent, std::future::pending()) => served.unwrap(),
        none = heard.recv() => assert_eq!(none, None),
        () = async { happens(run).await; std::future::pending().await } => {}
    }
    from.elapsed().as_secs() / 60
}

#[tokio::test(start_paused = true)]
async fn a_holder_waits_while_the_next_box_says_how_far_it_is() {
    assert_eq!(minutes_kept(async |_| {}).await, 15, "none comes");

    // Its start takes long, and moves on until it hangs.
    let slow = minutes_kept(async |run| {
        tokio::time::sleep(12 * MINUTE).await;
        for step in 0..10 {
            starting::note(&run, &step.to_string()).unwrap();
            tokio::time::sleep(MINUTE * 5 / 2).await;
        }
    });
    assert!((37..=39).contains(&slow.await), "12 minutes, nine steps of two and a half, and three at the last");

    // It brings data over for longer than a step may take, and then hangs.
    let moves = minutes_kept(async |run| {
        tokio::time::sleep(10 * MINUTE).await;
        starting::note(&run, "Tidying saved projects").unwrap();
        let moving = Moving::begins(&run);
        tokio::time::sleep(25 * MINUTE).await;
        drop(moving);
    });
    assert!((37..=39).contains(&moves.await));

    // It takes requests: an agent it didn't take up isn't kept for it.
    let over = minutes_kept(async |run| {
        starting::note(&run, "Serving local health requests").unwrap();
        tokio::time::sleep(14 * MINUTE).await;
        starting::over(&run).unwrap();
    });
    assert_eq!(over.await, 15);
}

/// A start that ended is followed by another within a moment: what it held is still there for that one.
#[tokio::test(start_paused = true)]
async fn a_holder_waits_for_the_start_after_one_that_ended() {
    let mut gone = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    gone.wait().unwrap();
    let pid = gone.id();
    let kept = minutes_kept(async |run| {
        let step = run.join("serve.step");
        fs::write(&step, format!("{pid}\n0\nOpening the setup and link\n")).unwrap();
        tokio::time::sleep(15 * MINUTE + MINUTE / 2).await;
        starting::note(&run, "Tidying saved projects").unwrap();
    });
    assert!((18..=19).contains(&kept.await));
    let none = minutes_kept(async |run| fs::write(run.join("serve.step"), format!("{pid}\n0\nOpening the setup and link\n")).unwrap());
    assert_eq!(none.await, 16, "no other comes");
}
