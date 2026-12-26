//! What a debug build says of the disk on its error output when a scenario asks
//! (`KUVO_TEST_DISK`): each file replaced, with its size and whether it held the same already,
//! each addition to one, and each wait for the disk.
use std::{path::Path, sync::LazyLock};

static ASKED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("KUVO_TEST_DISK").is_some());

/// Before `from` takes the place of `to`.
pub(super) fn replacing(from: &Path, to: &Path) {
    if *ASKED && let Ok(bytes) = std::fs::read(from) {
        writing(to, &bytes);
    }
}

/// Before `to` holds `bytes`.
pub(super) fn writing(to: &Path, bytes: &[u8]) {
    if *ASKED {
        let same = std::fs::read(to).is_ok_and(|held| held == bytes);
        eprintln!("disk-file {} {} {}", if same { "same" } else { "new" }, bytes.len(), to.display());
    }
}

pub fn added(to: &Path, bytes: usize) {
    if *ASKED {
        eprintln!("disk-added {bytes} {}", to.display());
    }
}

pub fn waited(path: &Path) {
    if *ASKED {
        eprintln!("disk-wait {}", path.display());
    }
}
