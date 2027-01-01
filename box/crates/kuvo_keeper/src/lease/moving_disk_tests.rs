//! Exercise the actual acquisition and recovery paths while each guard is live.
//! Different opens contend on Linux even when made from the same process.
use super::*;
use kuvo_store::rental;
use std::{fs, os::unix::fs::MetadataExt};

fn retired(home: &Home, name: &str) -> io::Result<()> {
    let path = home.run().join(name);
    let moved = home
        .root()
        .parent()
        .unwrap()
        .join("ascii-lazy/retired")
        .join(name);
    fs::create_dir_all(moved.parent().unwrap())?;
    fs::rename(&path, &moved)?;
    fs::copy(&moved, &path)?;
    assert_ne!(fs::metadata(path)?.ino(), fs::metadata(moved)?.ino());
    Ok(())
}

fn rental_home(scratch: &tempfile::TempDir) -> io::Result<Home> {
    let home = Home::new(scratch.path().join("home"))?;
    fs::create_dir_all(home.run())?;
    fs::write(home.run().join("rental-broker.json"), "{}")?;
    Ok(home)
}

fn while_leased(name: &'static str) -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = rental_home(&scratch)?;
    let lease = Lease::take(&home, name)?;
    retired(&home, name)?;
    assert!(!recover(&home, name, true)?, "a live lease was cleared");
    assert_eq!(
        Lease::take(&home, name).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    if name == SELECTION {
        assert!(crate::Admission::direct_write(&home).is_err());
    }
    drop(lease);
    drop(Lease::take(&home, name)?);
    Ok(())
}

#[test]
fn staging_remains_exclusive() -> io::Result<()> {
    while_leased(STAGING)
}

#[test]
fn a_rental_and_a_released_keeper_exclude_each_other() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = rental_home(&scratch)?;
    let path = home.run().join(KEEPER);
    let current = Lease::take(&home, KEEPER)?;
    let old = fs::File::open(&path)?;
    assert!(matches!(old.try_lock(), Err(fs::TryLockError::WouldBlock)));
    drop(current);
    old.try_lock()?;
    assert_eq!(
        Lease::take(&home, KEEPER).err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    drop(old);
    drop(Lease::take(&home, KEEPER)?);
    Ok(())
}

#[test]
fn selection_still_excludes_direct_writes() -> io::Result<()> {
    while_leased(SELECTION)
}

#[test]
fn preparing_still_prevents_standby() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = rental_home(&scratch)?;
    let preparing = rental::prepare(home.root())?;
    retired(&home, ".rental-preparing.lock")?;
    assert!(rental::standby(home.root(), Duration::ZERO).is_none());
    drop(preparing);
    assert!(rental::standby(home.root(), Duration::ZERO).is_some());
    Ok(())
}

#[test]
fn turns_on_both_files_must_finish_before_switching() -> io::Result<()> {
    let scratch = tempfile::tempdir()?;
    let home = rental_home(&scratch)?;
    let first = rental::turn(home.root())?;
    retired(&home, ".rental-turns.lock")?;
    let second = rental::turn(home.root())?;
    drop(second);
    assert_eq!(
        rental::switch(home.root()).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    drop(first);
    let switch = rental::switch(home.root())?;
    assert!(rental::turn(home.root()).is_err());
    drop(switch);
    drop(rental::turn(home.root())?);
    Ok(())
}

// The native keeper records its resident, but can die before publication.
// Exercise both forms of adoption and the shell's restart independently.
#[derive(Debug)]
enum Action {
    Recorded,
    Unrecorded,
    Restart,
}

fn moved_resident(action: Action) -> io::Result<()> {
    use super::tests::Started;
    use crate::worker::Worker;
    use std::{
        io::Read,
        os::unix::process::CommandExt,
        process::{Command, Stdio},
    };
    let scratch = tempfile::tempdir()?;
    let home = rental_home(&scratch)?;
    let release: crate::Release = "versions/0.8.0-111111111111/bin".parse()?;
    let program = release.executable(home.root());
    fs::create_dir_all(program.parent().unwrap())?;
    crate::test_program::copy("/bin/sh", &program)?;
    fs::write(home.root().join("serve"), "printf '!'; read -r done\n")?;
    let mut child = Started(
        Command::new(&program)
            .env_clear()
            .env("HOME", scratch.path())
            .env("KUVO_HOME", home.root())
            .current_dir(home.root())
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()?,
    );
    child.0.stdout.take().unwrap().read_exact(&mut [0])?;
    let pid = child.0.id();
    let identity = ProcessIdentity::read(pid)?.unwrap();
    let record = home.run().join("keeper-resident.json");
    fs::write(home.root().join(crate::SELECTOR), release.to_string())?;
    let owners = home.run().join(".client-owner");
    fs::create_dir(&owners)?;
    fs::write(owners.join(format!("owner-{pid}-0000000000000000")), "")?;
    fs::write(
        home.run().join("serve.json"),
        serde_json::json!({
            "formatVersion":1,"pid":pid,"startIdentity":identity.start_identity,
            "password":"test","port":1,"kept":false,"startedAt":1,"generation":uuid::Uuid::new_v4()
        })
        .to_string(),
    )?;
    if matches!(action, Action::Recorded) {
        fs::write(
            &record,
            serde_json::json!({
                "identity":identity,"release":release.to_string(),"job":"test"
            })
            .to_string(),
        )?;
    }
    let moved = scratch.path().join("original");
    fs::rename(&program, &moved)?;
    let found = || match action {
        Action::Recorded => Worker::adopt(home.root(), &record).map(|worker| worker.is_some()),
        Action::Unrecorded => {
            Worker::adopt_unrecorded(home.root(), &record).map(|worker| worker.is_some())
        }
        Action::Restart => crate::shell_kept::make_way(&home, pid, Duration::from_secs(1)),
    };
    crate::test_program::copy("/bin/true", &program)?;
    assert!(!found()?, "a different program at this path");
    crate::test_program::copy(&moved, &program)?;
    fs::remove_file(home.run().join("rental-broker.json"))?;
    assert!(
        !found()?,
        "ordinary computers still require the original path"
    );
    fs::write(home.run().join("rental-broker.json"), "{}")?;
    assert!(found()?, "{action:?} lost this home's resident");
    Ok(())
}

#[test]
fn adopt_after_the_resident_moves() -> io::Result<()> {
    moved_resident(Action::Recorded)
}

#[test]
fn adopt_after_the_resident_moves_without_a_keeper_record() -> io::Result<()> {
    moved_resident(Action::Unrecorded)
}

#[test]
fn restart_after_the_shell_resident_moves() -> io::Result<()> {
    moved_resident(Action::Restart)
}

// The shell's repair command also holds staging. Use a pipe to keep it at
// the point between taking its lease and returning, even on a fast disk.
#[test]
fn recover_moved_repair_only_with_its_staging_lock() -> io::Result<()> {
    use super::tests::Started;
    use std::{
        io::Read,
        os::unix::process::CommandExt,
        process::{Command, Stdio},
    };
    let scratch = tempfile::tempdir()?;
    let home = rental_home(&scratch)?;
    let program = home.root().join("bin/kuvo-box");
    fs::create_dir_all(program.parent().unwrap())?;
    crate::test_program::copy("/bin/sh", &program)?;
    fs::write(home.root().join("repair"), "printf '!'; read -r done\n")?;
    for name in [UPDATER, STAGING] {
        let mut child = Started(
            Command::new("flock")
                .env_clear()
                .env("HOME", scratch.path())
                .env("KUVO_HOME", home.root())
                .current_dir(home.root())
                .args(["--no-fork", "--nonblock"])
                .arg(home.run().join(name))
                .arg(&program)
                .args(["repair", "--format-version", "1"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .process_group(0)
                .spawn()?,
        );
        child.0.stdout.take().unwrap().read_exact(&mut [0])?;
        let record = Record {
            identity: ProcessIdentity::read(child.0.id())?.unwrap(),
            home: home.root().canonicalize()?,
            executable: program.canonicalize()?,
            heartbeat: clock(&home)?,
            observed: false,
        };
        files::write_secret(&record_path(&home, name), &serde_json::to_vec(&record)?)?;
        let retired = scratch.path().join(name);
        fs::rename(&program, &retired)?;
        crate::test_program::copy(&retired, &program)?;
        let recovered = recover_at(&home, name, true, record.heartbeat + EXPIRES_MS)?;
        assert_eq!(recovered, name == STAGING);
        assert_eq!(record.identity.state() == ProcessState::Stale, recovered);
    }
    Ok(())
}

#[test]
fn rental_census_counts_neither_side_of_an_updater_handover_as_work() -> io::Result<()> {
    use super::tests::Started;
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };

    let scratch = tempfile::tempdir()?;
    let home = rental_home(&scratch)?;
    let program = home.root().join("rescue/kuvo-box");
    fs::create_dir_all(program.parent().unwrap())?;
    crate::test_program::copy("/bin/sh", &program)?;
    // The recorded updater is a direct child of the last verified updater.
    // Hold both open until the census has read the actual process tree.
    fs::write(
        home.root().join("keep"),
        r#"
if [ "$1" = rescue ]; then
    exec 3<&0
    "$KUVO_HOME/rescue/kuvo-box" keep updates <&3 &
    wait
else
    echo $$
    read -r done
fi
"#,
    )?;
    let mut first = Started(
        Command::new(&program)
            .env_clear()
            .env("KUVO_HOME", home.root())
            .current_dir(home.root())
            .args(["keep", "rescue"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut pid = String::new();
    BufReader::new(first.0.stdout.take().unwrap()).read_line(&mut pid)?;
    let next = ProcessIdentity::read(pid.trim().parse().unwrap())?.unwrap();
    let previous = ProcessIdentity::read(first.0.id())?.unwrap();
    let verified = home.run().join("keeper-verified");
    files::write_secret(
        &home.run().join("keeper-updater-owner"),
        &serde_json::to_vec(&next)?,
    )?;
    files::write_secret(&verified, &serde_json::to_vec(&previous)?)?;
    // The census excludes the returned process and its descendants.
    assert_eq!(rental_updater(&home), Some(previous.pid));
    let mut stale = previous;
    stale.start_identity.push('0');
    files::write_secret(&verified, &serde_json::to_vec(&stale)?)?;
    assert_eq!(rental_updater(&home), Some(next.pid));
    drop(first.0.stdin.take());
    first.0.wait()?;
    Ok(())
}
