use std::{
    fs, io,
    path::{Path, PathBuf},
};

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
pub(crate) struct Files(PathBuf);

impl Files {
    pub fn new(home: PathBuf) -> Self {
        Self(home)
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    pub fn root(&self) -> &Path {
        &self.0
    }

    pub fn read<T: DeserializeOwned>(&self, relative: &str) -> Result<Option<T>, Error> {
        let path = self.path(relative);
        kuvo_store::files::read_json(&path).map_err(|error| file_error(&path, "read", error))
    }

    /// A file Kuvo's release carries (`kuvo_store::home::carried`).
    pub fn read_carried<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Error> {
        let path = kuvo_store::home::carried(&self.0, name);
        kuvo_store::files::read_json(&path).map_err(|error| file_error(&path, "read", error))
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
        let published = if relative.starts_with("run/setup-checkpoints/") {
            kuvo_store::files::write_atomic_through(&path, bytes, &self.path("run"))
        } else {
            kuvo_store::files::write_atomic(&path, bytes)
        };
        published.map_err(|error| file_error(&path, "publish", error))
    }
}
