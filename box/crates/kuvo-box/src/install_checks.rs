//! Checks the installers share before they change a home: what's in place is a plain folder or
//! file, and nothing of the box's runs there.

use std::{fs, io, path::Path};

use kuvo_os::process::ProcessIdentity;
use kuvo_store::{files, home::Home};
use serde_json::Value;

pub fn regular(path: &Path, directory: bool) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(entry)
            if if directory {
                entry.is_dir()
            } else {
                entry.is_file()
            } =>
        {
            Ok(())
        }
        Ok(_) => Err(io::Error::other(format!(
            "{} is outside the saved installation.",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
pub async fn resident_answers(home: &Home) -> io::Result<bool> {
    Ok(if let Some(record) = files::read_process::<kuvo_server::ServeRecord>(&home.run().join("serve.json"))?
    {
        kuvo_keeper::resident_info(home.root(), record.pid).await?.is_some()
    } else {
        false
    })
}

#[cfg(unix)]
pub async fn wait_for_resident(home: &Home) -> io::Result<()> {
    let listen = async {
        loop {
            if resident_answers(home).await? {
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), listen)
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "The installed keeper did not answer.",
            )
        })?
}

pub fn check_stopped(home: &Home) -> io::Result<()> {
    if home.run().join(".launching").exists() || home.run().join("update-trial").exists() {
        return Err(installation_busy());
    }
    check_processes_stopped(home)
}

pub fn installation_busy() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "Another installation change is under way.",
    )
}

pub fn running() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "Kuvo is still running on this computer.",
    )
}

pub fn process_pid(home: &Home, file: &str) -> io::Result<Option<u32>> {
    let path = home.run().join(file);
    regular(&path, false)?;
    let Some(value) = files::read_process::<Value>(&path)? else {
        return Ok(None);
    };
    Ok(value
        .as_u64()
        .or_else(|| value["pid"].as_u64())
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid > 1))
}

pub fn check_processes_stopped(home: &Home) -> io::Result<()> {
    for file in [
        "box.pid",
        "link.pid",
        "engine.json",
        "bridge.json",
        "agents.pid",
        "serve.json",
    ] {
        if let Some(pid) = process_pid(home, file)?
            && ProcessIdentity::read(pid)?.is_some()
            && !kuvo_os::process::of_another_account(pid)
        {
            return Err(running());
        }
    }
    Ok(())
}

#[test]
fn a_torn_discovery_record_names_no_process() {
    let root = tempfile::tempdir().unwrap();
    let home = Home::new(root.path().into()).unwrap();
    fs::create_dir(home.run()).unwrap();
    for name in ["serve.json", "link.pid"] {
        let path = home.run().join(name);
        for broken in ["", "{", "12x"] {
            fs::write(&path, broken).unwrap();
            assert_eq!(process_pid(&home, name).unwrap(), None);
            check_stopped(&home).unwrap();
        }
        fs::write(&path, if name == "serve.json" { r#"{"pid":123}"# } else { "123" }).unwrap();
        assert_eq!(process_pid(&home, name).unwrap(), Some(123));
        fs::remove_file(path).unwrap();
    }
    fs::create_dir(home.run().join("serve.json")).unwrap();
    assert!(files::read_process::<Value>(&home.run().join("serve.json")).is_err());
    fs::remove_dir(home.run().join("serve.json")).unwrap();
    fs::write(home.run().join("bridge.json"), "").unwrap();
    assert!(check_stopped(&home).is_err());
}
