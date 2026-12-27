//! The conformance resident on any OS. No native prompts, processes or System Settings.
use super::*;

pub(super) fn active(home: &Path) -> bool {
    home.join("test-mac.json").is_file()
}

fn read(home: &Path) -> Value {
    fs::read(home.join("test-mac.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn kind(home: &Path) -> Kind {
    if read(home)["machine"] == true {
        Kind::Machine
    } else {
        Kind::OwnMac
    }
}

pub(super) fn note(home: &Path) -> Option<Observation> {
    let facts = read(home);
    Some(Observation {
        v: 1,
        pid: 2,
        started: 0.,
        observed_at: 0.,
        screen_recording: facts["screenRecording"].clone(),
        accessibility: facts["accessibility"].clone(),
        full_disk_access: facts["fullDiskAccess"].clone(),
    })
}

pub(super) struct Display(pub PathBuf);

impl Screen for Display {
    fn at_screen(&self) -> Option<AtScreen> {
        match read(&self.0)["at"].as_str()? {
            "you" => Some(AtScreen::You),
            "nobody" => Some(AtScreen::Nobody),
            "someone" => Some(AtScreen::Someone),
            _ => None,
        }
    }
    fn open(&self, address: &str) -> std::io::Result<()> {
        assert!(
            Permission::ALL
                .iter()
                .any(|permission| permission.settings() == address)
        );
        if read(&self.0)["fail"] == true {
            return Err(std::io::ErrorKind::Other.into());
        }
        Ok(())
    }
    fn reveal(&self, bundle: &Path) -> std::io::Result<()> {
        assert_eq!(bundle, self.0.join("bin/Kuvo Helper.app"));
        Ok(())
    }
}
