// Even where there is no native watch, tracking an executable never reads it into memory.
#![cfg(target_os = "linux")]

use kuvo_os::watch::{Backend, Notice, Options, WatchHub};
use std::{fs, time::Duration};

fn read_bytes() -> u64 {
    fs::read_to_string("/proc/self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rchar: ")?.parse().ok())
        .unwrap()
}

#[tokio::test]
async fn polling_a_program_checks_its_metadata_only_and_sees_replacement() {
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join("program");
    let make = |path| {
        let file = fs::File::create(path).unwrap();
        file.set_len(300 << 20).unwrap();
        file.set_modified(std::time::UNIX_EPOCH).unwrap();
    };
    make(&program);
    let hub = WatchHub::new(Duration::ZERO, Duration::from_millis(100), true);
    let before = read_bytes();
    let cpu = kuvo_os::process::own_usage().unwrap().1;
    let mut watch = hub
        .subscribe(folder.path(), Options::default())
        .await
        .unwrap();
    assert_eq!(watch.backend(), Backend::Poll);
    assert!(matches!(watch.recv().await, Some(Notice::Rescan)));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let bytes = read_bytes() - before;
    let used = kuvo_os::process::own_usage().unwrap().1 - cpu;
    assert!(
        bytes < 1 << 20,
        "read {bytes} bytes and spent {used:?} of CPU"
    );
    assert!(used < Duration::from_millis(120), "spent {used:?} of CPU");
    let next = folder.path().join("replacement");
    make(&next);
    fs::rename(next, program).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Notice::Changed { paths } = watch.recv().await.unwrap()
                && paths.iter().any(|p| p == std::path::Path::new("program"))
            {
                break;
            }
        }
    })
    .await
    .unwrap();
}
