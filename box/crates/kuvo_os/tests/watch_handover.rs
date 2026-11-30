//! Folders watched beside others that come and go.

use kuvo_os::watch::{Notice, Options, WatchHub};
use std::{fs, path::Path, time::Duration};

/// A folder watched while other folders are watched and let go is told of its own changes, and is
/// never asked to look at everything again for them. On macOS each one restarted the file events
/// stream, and every folder watched anywhere was told to look at everything again: usage, the
/// conversation list, the Work Queue, all at once, several times a second (#5165).
#[tokio::test]
async fn folders_coming_and_going_never_make_another_look_again() {
    let temp = tempfile::tempdir().unwrap();
    let kept = temp.path().join("kept");
    fs::create_dir(&kept).unwrap();
    let hub = WatchHub::new(Duration::from_millis(100), Duration::from_secs(1), false);
    let mut watch = hub
        .subscribe(&kept, Options { recursive: true, create: false })
        .await
        .unwrap();
    assert!(matches!(watch.recv().await, Some(Notice::Rescan)), "a watch starts with a look");
    for n in 0..5 {
        let other = temp.path().join(format!("other-{n}"));
        fs::create_dir(&other).unwrap();
        let passing = hub.subscribe(&other, Options::default()).await.unwrap();
        if n == 2 {
            fs::write(kept.join("written"), "while others came and went").unwrap();
        }
        drop(passing);
        // (Let go after its grace: the stream changes again.)
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let mut told = false;
    let until = tokio::time::Instant::now() + Duration::from_secs(3);
    while let Ok(Some(notice)) = tokio::time::timeout_at(until, watch.recv()).await {
        match notice {
            Notice::Changed { paths } => told |= paths.iter().any(|path| path == Path::new("written")),
            Notice::Rescan => panic!("another folder's watch made this one look at everything again"),
            Notice::Failed(error) => panic!("{error}"),
        }
    }
    assert!(told, "the change made while the stream changed was lost");
}
