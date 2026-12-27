use std::{
    fs, io,
    path::{Path, PathBuf},
};

use kuvo_store::{messages, wakes, work_queue};
use serde::{Serialize, de::DeserializeOwned};

use crate::Error;

fn file_error(path: &Path, action: &'static str, source: io::Error) -> Error {
    Error::File {
        action,
        path: path.into(),
        source,
    }
}

#[derive(Clone)]
pub(crate) struct Files {
    home: PathBuf,
    // Keep the setup writer and its WAL open as long as its owner is here.
    _setup: std::sync::Arc<kuvo_store::link::Database>,
}

impl Files {
    pub fn new(home: PathBuf) -> Self {
        Self { _setup: kuvo_store::link::Database::of(&home), home }
    }

    /// Reads the Work Queue as it was last saved. None: there's none here.
    pub fn queue<T>(&self, read: impl FnOnce(&work_queue::Tables<'_>) -> Result<T, work_queue::Error>) -> Result<Option<T>, Error> {
        work_queue::read(&self.home, read).map_err(|error| file_error(&self.path(work_queue::FILE), "read", io::Error::other(error)))
    }

    pub fn ask_pending(&self) -> Result<bool, Error> {
        use kuvo_store::work;
        work::Database::saved(&self.home, |tables| tables.ask_pending())
            .map(Option::unwrap_or_default)
            .map_err(|error| file_error(&self.path("run/work/work.db"), "read", io::Error::other(error)))
    }

    /// Reads the wake-ups and watches as they were last saved: each bot's and conversation's that has any.
    pub fn wakes(&self) -> Result<Vec<wakes::Contents>, Error> {
        let all = wakes::from_files::saved(&self.home).map_err(|error| file_error(&self.path(wakes::FILE), "read", io::Error::other(error)))?;
        Ok(all.into_iter().filter(|all| !all.wakes.is_empty() || !all.watches.is_empty()).collect())
    }

    pub fn queue_state<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Error> {
        let Some(kept) = self.queue(|tables| tables.state(name))?.flatten() else { return Ok(None) };
        serde_json::from_value(kept).map(Some).map_err(|error| file_error(&self.path(work_queue::FILE), "read", error.into()))
    }

    /// Whether a message waits in any conversation here.
    pub fn messages_wait(&self) -> Result<bool, Error> {
        messages::read_in(&self.home, messages::line::any)
            .map(Option::unwrap_or_default)
            .map_err(|error| file_error(&self.path(messages::FOLDER), "read", io::Error::other(error)))
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.home.join(relative)
    }

    pub fn root(&self) -> &Path {
        &self.home
    }

    pub fn read<T: DeserializeOwned>(&self, relative: &str) -> Result<Option<T>, Error> {
        let path = self.path(relative);
        kuvo_store::files::read_json(&path).map_err(|error| file_error(&path, "read", error))
    }

    pub fn read_process<T: DeserializeOwned>(&self, relative: &str) -> Result<Option<T>, Error> {
        let path = self.path(relative);
        kuvo_store::files::read_process(&path).map_err(|error| file_error(&path, "read", error))
    }

    /// A file Kuvo's release carries (`kuvo_store::home::carried`).
    pub fn read_carried<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Error> {
        let path = kuvo_store::home::carried(&self.home, name);
        kuvo_store::files::read_json(&path).map_err(|error| file_error(&path, "read", error))
    }

    pub fn link<T: DeserializeOwned>(&self) -> Result<Option<T>, Error> {
        let path = self.path(kuvo_store::link::PATH);
        kuvo_store::link::read(&path).map_err(|error| file_error(&path, "read", error))
    }

    pub fn lock_link(&self) -> Result<kuvo_store::locks::OwnedLock, Error> {
        let path = self.path(kuvo_store::link::PATH);
        kuvo_store::link::lock(&path).map_err(|error| file_error(&path, "lock", error))
    }

    pub fn names(&self, relative: &str) -> Result<Vec<String>, Error> {
        let path = self.path(relative);
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(file_error(&path, "list", error)),
        };
        entries
            .map(|entry| {
                entry
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .map_err(|source| file_error(&path, "list", source))
            })
            .collect()
    }

    pub fn remove(&self, relative: &str) -> Result<(), Error> {
        let path = self.path(relative);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(file_error(&path, "remove", error)),
        }
    }

    pub fn write(&self, relative: &str, value: &impl Serialize) -> Result<(), Error> {
        let path = self.path(relative);
        let bytes = serde_json::to_vec(value).map_err(|source| Error::Json { path, source })?;
        self.write_bytes(relative, &bytes)
    }

    pub fn write_bytes(&self, relative: &str, bytes: &[u8]) -> Result<(), Error> {
        let path = self.path(relative);
        let published = if relative == "run/link.version" {
            // The current resident's answer identifies the build after a restart.
            kuvo_store::files::write_atomic_unflushed_if_changed(&path, bytes)
        } else if relative.starts_with("run/setup-checkpoints/") {
            kuvo_store::files::write_atomic_through(&path, bytes, &self.path("run"))
        } else {
            kuvo_store::files::write_atomic(&path, bytes)
        };
        published.map_err(|error| file_error(&path, "publish", error))
    }
}
