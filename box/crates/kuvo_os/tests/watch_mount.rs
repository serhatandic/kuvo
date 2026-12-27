//! Run with bindfs in a private Linux mount namespace.
#![cfg(target_os = "linux")]

use kuvo_os::watch::{Backend, Notice, Options, WatchHub};
use std::{fs, path::Path, process::Command, time::Duration};

struct Mounted<'a>(&'a Path);

impl Drop for Mounted<'_> {
    fn drop(&mut self) {
        assert!(
            Command::new("fusermount3")
                .arg("-uz")
                .arg(self.0)
                .status()
                .unwrap()
                .success()
        );
    }
}

#[tokio::test]
#[ignore = "requires Linux with permission to mount bindfs"]
async fn watching_follows_the_disk_as_it_fills_and_returns() {
    let temp = tempfile::tempdir().unwrap();
    let backing = temp.path().join("filling");
    let home = temp.path().join("mounted home");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&backing).unwrap();
    let hub = WatchHub::new(Duration::ZERO, Duration::from_secs(5), false);
    let mut watch = hub.subscribe(&home, Options::default()).await.unwrap();
    assert_eq!(watch.backend(), Backend::Native);
    assert!(matches!(watch.recv().await, Some(Notice::Rescan)));

    assert!(
        Command::new("bindfs")
            .arg("--no-allow-other")
            .arg(&backing)
            .arg(&home)
            .status()
            .unwrap()
            .success()
    );
    let mounted = Mounted(&home);
    let soon = Duration::from_secs(3);
    assert!(matches!(
        tokio::time::timeout(soon, watch.recv()).await.unwrap(),
        Some(Notice::Rescan)
    ));
    assert_eq!(watch.backend(), Backend::Poll);
    // Another subscriber starts on the temporary filesystem, as on a cold machine.
    let mut cold = hub.subscribe(&home, Options::default()).await.unwrap();
    assert_eq!(cold.backend(), Backend::Poll);
    assert!(matches!(cold.recv().await, Some(Notice::Rescan)));
    drop(mounted);
    for stream in [&mut watch, &mut cold] {
        assert!(matches!(
            tokio::time::timeout(soon, stream.recv()).await.unwrap(),
            Some(Notice::Rescan)
        ));
        assert_eq!(stream.backend(), Backend::Native);
    }
    fs::write(home.join("program"), "updated").unwrap();
    for stream in [&mut watch, &mut cold] {
        let Some(Notice::Changed { paths }) =
            tokio::time::timeout(soon, stream.recv()).await.unwrap()
        else {
            panic!("no event from the disk now mounted here");
        };
        assert!(paths.contains(&"program".into()));
    }
}

/// A socket bound through the temporary filesystem looks unchanged afterwards
/// (same path and file number), but Linux refuses it on the underlying disk.
#[tokio::test]
#[ignore = "requires Linux with permission to mount bindfs"]
async fn the_same_resident_answers_its_private_socket_on_the_new_disk() {
    use kuvo_os::ipc::{Channel, Endpoint};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let mount = || {
        assert!(
            Command::new("bindfs")
                .arg("--no-allow-other")
                .arg(&home)
                .arg(&home)
                .status()
                .unwrap()
                .success()
        );
        Mounted(&home)
    };
    let mounted = mount();
    let endpoint = Endpoint::new(&home.join("tools.sock"), &[0; 32], Channel::Tools).unwrap();
    let mut listener = endpoint.bind().unwrap();
    let accepting = tokio::spawn(async move {
        for n in 1..=4 {
            listener.accept().await.unwrap().write_u8(n).await.unwrap();
        }
    });
    let reaches = async |n| {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match endpoint.connect().await {
                    Ok(mut client) => return client.read_u8().await.unwrap(),
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                        ) =>
                    {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        })
        .await
        .map(|got| assert_eq!(got, n))
        .expect("the mounted socket stopped answering");
    };
    reaches(1).await;
    drop(mounted);
    reaches(2).await;
    let mounted = mount();
    reaches(3).await;
    drop(mounted);
    reaches(4).await;
    accepting.await.unwrap();
}
