// The setup's owner outlives a panic: the caller is told to try again, the owner starts again
// from what it saved, and the next request is answered.

use super::{Command, SetupRuntime};
use crate::Error;

#[tokio::test]
async fn a_panicking_step_says_try_again_and_the_next_request_is_answered() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("box");
    let runtime = SetupRuntime::prepare(&home, "Studio".into(), false, None)
        .await
        .unwrap()
        .start(None)
        .unwrap();
    let handle = runtime.handle();
    let read = || kuvo_store::link::read::<serde_json::Value>(&home.join(kuvo_store::link::PATH)).unwrap().unwrap();
    let saved = read();
    assert!(
        handle
            .request_command(Command::MaySwitchFleet)
            .await
            .is_ok()
    );

    let lost = handle.request_command(Command::Panic).await;
    assert!(matches!(lost, Err(Error::Restarted)), "{:?}", lost.err());
    assert_eq!(
        Error::Restarted.to_string(),
        "This computer's setup stopped on an error and started again. Try again."
    );

    assert!(
        handle
            .request_command(Command::MaySwitchFleet)
            .await
            .is_ok()
    );
    assert_eq!(read(), saved);
}
