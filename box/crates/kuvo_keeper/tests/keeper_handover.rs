//! The real keeper adopts a confirmed release's keeper for the rescue job and hands updating to it,
//! or goes back to the last good one when it doesn't take over. Scratch homes, stand-in releases,
//! a feed of the test's own (or one nobody answers); nothing outside the test's own folder.
#![cfg(unix)]

#[path = "../../../test/program.rs"]
mod test_program;

use std::{
    fs,
    io::{Read as _, Write as _},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer as _, SigningKey};
use kuvo_os::process::{ProcessIdentity, ProcessState};
use sha2::{Digest as _, Sha256};

const SIGNER: [u8; 32] = [71; 32];

struct Scratch {
    _dir: tempfile::TempDir,
    profile: PathBuf,
    home: PathBuf,
}

impl Scratch {
    /// A home whose rescue job runs `old`, with `release_keeper` as its selected release's keeper.
    fn new(old: &str, release_keeper: &Path) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let home = dir.path().join("state");
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(home.join("run")).unwrap();
        executable(&home.join("rescue/kuvo-box"), old.as_bytes());
        fs::write(home.join("run/rescue-installed"), "").unwrap();
        // Admission uses the retained signed pack, never the mutable receipt.
        let program = fs::read(release_keeper).unwrap();
        let list = serde_json::json!({"kuvo":"box/1","launch":"rust","version":"0.8.1",
            "files":{"bin/kuvo-box":format!("{:x}",Sha256::digest(&program))}})
        .to_string();
        let zipped = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(zipped);
        for (name, bytes) in [
            ("box.json", list.as_bytes()),
            ("bin/kuvo-box", program.as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o700);
            header.set_cksum();
            tar.append_data(&mut header, name, bytes).unwrap();
        }
        let pack = tar.into_inner().unwrap().finish().unwrap();
        let hash = format!("{:x}", Sha256::digest(&pack));
        let release = format!("versions/0.8.1-{}/bin", &hash[..12]);
        let bin = home.join(&release);
        executable(&bin.join("kuvo-box"), &program);
        let folder = bin.parent().unwrap();
        fs::write(folder.join("box.json"), list).unwrap();
        fs::write(folder.join("pack"), pack).unwrap();
        let descriptor =
            serde_json::json!({"url":"https://example.invalid/pack.tar.gz","sha256":hash});
        let target = kuvo_keeper::manifest::local_target().unwrap();
        let manifest = serde_json::json!({"kuvo":"box/1","launch":"rust","version":"0.8.1",
            "spreads":true,"pack":descriptor,"packs":{target:descriptor}})
        .to_string();
        let signer = SigningKey::from_bytes(&SIGNER);
        let signature = signer.sign(&[b"kuvo-box v1\n", manifest.as_bytes()].concat());
        fs::write(folder.join("boxes.json"), serde_json::json!({
            "manifest":STANDARD.encode(manifest),"signature":STANDARD.encode(signature.to_bytes()),
            "key":STANDARD.encode(signer.verifying_key().to_bytes())
        }).to_string()).unwrap();
        fs::write(home.join("active-release"), release).unwrap();
        Self {
            _dir: dir,
            profile,
            home,
        }
    }

    /// Where its signed release is the feed's, for as long as the test runs.
    fn feed(&self) -> String {
        let signed = fs::read(self.home.join("versions").join(self.release()).join("boxes.json")).unwrap();
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/boxes-beta.json", server.local_addr().unwrap());
        thread::spawn(move || {
            for mut asked in server.incoming().flatten() {
                let _ = asked.read(&mut [0; 4096]);
                let _ = write!(asked, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", signed.len());
                let _ = asked.write_all(&signed);
            }
        });
        url
    }

    fn release(&self) -> String {
        let active = fs::read_to_string(self.home.join("active-release")).unwrap();
        active.trim().split('/').nth(1).unwrap().to_owned()
    }

    fn updater(&self, program: &Path, feed: &str) -> Child {
        Command::new(program)
            .args(["keep", "updates"])
            .env_clear()
            .env("HOME", &self.profile)
            .env("PATH", "/usr/bin:/bin")
            .env("KUVO_HOME", &self.home)
            .env("KUVO_TEST_RELEASE_FEED", feed)
            .env(
                "KUVO_TEST_RELEASE_KEY",
                STANDARD.encode(SigningKey::from_bytes(&SIGNER).verifying_key().to_bytes()),
            )
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn owner(&self) -> Option<ProcessIdentity> {
        serde_json::from_slice(&fs::read(self.home.join("run/keeper-updater-owner")).ok()?).ok()
    }

    fn rescue(&self, label: &str) -> Vec<u8> {
        fs::read(self.home.join("rescue").join(label)).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Every updater here stops when the home is turned off.
        let _ = fs::write(self.home.join("run/off"), "");
        if let Some(owner) = self.owner() {
            let stopped = until(Duration::from_secs(10), || {
                (owner.state() != ProcessState::Live).then_some(())
            });
            // (One that outlives `off` is ended by its exact PID, still checked as the same.)
            if stopped.is_none() && owner.state() == ProcessState::Live {
                let _ = Command::new("/bin/kill")
                    .args(["-KILL", &owner.pid.to_string()])
                    .status();
            }
        }
    }
}

fn executable(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    test_program::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn digest(path: &Path) -> String {
    use sha2::Digest as _;
    format!("{:x}", sha2::Sha256::digest(fs::read(path).unwrap()))
}

fn until<T>(limit: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + limit;
    loop {
        if let Some(value) = check() {
            return Some(value);
        }
        if Instant::now() >= end {
            return None;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn keeper() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_kuvo-keeper"))
}

/// The keeper the rescue job ran before: the same program, by another file.
fn old_keeper() -> String {
    format!("#!/bin/sh\nexec '{}' \"$@\"\n", keeper().display())
}

#[test]
fn a_confirmed_releases_keeper_takes_updating_over_from_the_old_one() {
    let scratch = Scratch::new(&old_keeper(), &keeper());
    let mut old = scratch.updater(&scratch.home.join("rescue/kuvo-box"), &scratch.feed());
    let status = until(Duration::from_secs(60), || old.try_wait().unwrap())
        .expect("the old updater hands over and ends");
    assert!(status.success());
    let owner = scratch.owner().expect("the new keeper owns updates");
    assert_ne!(owner.pid, old.id());
    assert_eq!(owner.state(), ProcessState::Live);
    assert_eq!(scratch.rescue("kuvo-box"), fs::read(keeper()).unwrap());
    assert_eq!(
        scratch.rescue("kuvo-box-last-good"),
        old_keeper().as_bytes()
    );
}

#[test]
fn a_keeper_that_answers_but_never_takes_over_gives_way_to_the_last_good_one() {
    let dir = tempfile::tempdir().unwrap();
    // It answers the probe, then ends instead of updating.
    let quitter = dir.path().join("quitter");
    executable(
        &quitter,
        b"#!/bin/sh\n[ \"$1 $2\" = 'keep probe' ] && echo 'kuvo-keeper probe ok'\nexit 0\n",
    );
    let scratch = Scratch::new(&old_keeper(), &quitter);
    let mut old = scratch.updater(&scratch.home.join("rescue/kuvo-box"), "http://127.0.0.1:9/boxes-beta.json");
    let pid = old.id();
    until(Duration::from_secs(60), || {
        (scratch.rescue("kuvo-box") == old_keeper().as_bytes()
            && fs::read_to_string(scratch.home.join("rescue/keeper.json"))
                .is_ok_and(|kept| kept.contains(&digest(&quitter))))
        .then_some(())
    })
    .expect("the last good keeper is back and the new one refused");
    let owner = until(Duration::from_secs(10), || {
        scratch.owner().filter(|owner| owner.pid == pid)
    })
    .expect("the old updater carries on");
    assert_eq!(owner.state(), ProcessState::Live);
    assert_eq!(old.try_wait().unwrap(), None);
    fs::write(scratch.home.join("run/off"), "").unwrap();
    until(Duration::from_secs(10), || old.try_wait().unwrap()).expect("off ends it");
}
