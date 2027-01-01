// Compiled as a test module of the released keeper (see docs/releases.md).
// test_rust_packs.mjs supplies the two signed records and six packs. Only
// the programs, clock and the trial's health verdict are stand-ins.
use crate::{Installation, fleet::Candidate, manifest, stone};
use kuvo_store::{home::Home, layout};
use std::{fs, path::PathBuf};

#[tokio::test]
async fn from_confirmed_0_8_0() {
    let media = PathBuf::from(std::env::var_os("KUVO_TEST_RELEASE_MEDIA").unwrap());
    let read = |name: &str| fs::read_to_string(media.join(name)).unwrap();
    for rollback in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("home")).unwrap();
        fs::create_dir_all(home.root()).unwrap();
        layout::publish(&home).unwrap();
        let keys = crate::fleet::trusted_keys(&home);
        let install = Installation::open(&home).unwrap();
        let old = Candidate::verify(read("boxes.json"), &keys).unwrap();
        let previous = old.local().unwrap().target().unwrap();
        let folder = previous.folder(home.root());
        fs::create_dir_all(folder.join("bin")).unwrap();
        fs::write(previous.executable(home.root()), "old program").unwrap();
        fs::write(
            folder.join("box.json"),
            r#"{"kuvo":"box/1","version":"0.8.0","launch":"rust"}"#,
        )
        .unwrap();
        fs::write(folder.join("boxes.json"), old.envelope()).unwrap();
        install.select(previous.clone(), false).await.unwrap();
        assert!(stone::past(&home, &keys));

        let live = read(stone::feed_name(stone::past(&home, &keys)));
        let candidate = Candidate::verify(live.clone(), &keys).unwrap();
        assert_eq!(candidate.version(), "0.8.1");
        assert_eq!(candidate.requires(), Some("0.8.0"));
        candidate.admitted(&home, &keys).unwrap();
        assert_eq!(candidate.bridge(&keys).unwrap().unwrap().version(), "0.8.0-beta.49");
        let signed = manifest::SignedRelease::verify(live.as_bytes(), &keys).unwrap();
        for os in ["apple-darwin", "pc-windows-gnullvm", "unknown-linux-musl"] {
            for cpu in ["aarch64", "x86_64"] {
                let target = format!("{cpu}-{os}");
                let pack = signed.pack_for(&target).unwrap();
                let name = pack.filename().unwrap();
                assert_eq!(name, format!("box-0.8.1-{target}.tar.gz"));
                crate::staging::verify_pack(&mut fs::File::open(media.join(name)).unwrap(), pack).unwrap();
                assert_eq!(signed.app_for(&target).is_some(), target != "x86_64-apple-darwin");
            }
        }

        let pack = fs::File::open(media.join(candidate.pack_name().unwrap())).unwrap();
        candidate
            .clone()
            .prepare_file(home.clone(), pack, |_| {})
            .await
            .unwrap();
        assert_eq!(install.selected().unwrap(), previous);
        let later = Candidate::verify(read("later.json"), &keys).unwrap();
        assert!(later.switch_at() > 0);
        later.activate(&home, later.switch_at() - 1).await.unwrap();
        assert_eq!(install.selected().unwrap(), previous);

        candidate.activate(&home, candidate.switch_at()).await.unwrap();
        let next = candidate.local().unwrap().target().unwrap();
        assert_eq!(install.selected().unwrap(), next);
        if rollback {
            install.rollback(&next, &previous, "failed health check").await.unwrap();
            assert_eq!(install.selected().unwrap(), previous);
            assert!(!candidate.is_prepared(&home).unwrap());
        } else {
            install.confirm(&next).await.unwrap();
            assert_eq!(install.selected().unwrap(), next);
        }
        assert!(!home.run().join("previous").exists());
        assert!(stone::past(&home, &keys));
    }
}
