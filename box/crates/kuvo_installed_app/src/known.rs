//! The account's own folders, as Windows says where they are (they can be moved).

use std::{io, path::PathBuf};

use windows::{
    Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_LocalAppData, FOLDERID_Programs, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    },
    core::GUID,
};

fn known(folder: &GUID) -> io::Result<PathBuf> {
    // SAFETY: a known folder's ID; the path comes back as a string this frees.
    unsafe {
        let path = SHGetKnownFolderPath(folder, KF_FLAG_DEFAULT, None)?;
        let text = path.to_string();
        CoTaskMemFree(Some(path.0.cast()));
        text.map(PathBuf::from).map_err(io::Error::other)
    }
}

/// `%LOCALAPPDATA%`.
pub(crate) fn local_data() -> io::Result<PathBuf> {
    known(&FOLDERID_LocalAppData)
}

/// The account's own Start menu programs.
pub(crate) fn programs() -> io::Result<PathBuf> {
    known(&FOLDERID_Programs)
}
