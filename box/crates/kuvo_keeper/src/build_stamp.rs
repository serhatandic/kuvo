//! The commit and version of a release, in the resident and its independent keeper.
//!
//! Neither is compiled in: `scripts/stamp-programs.py` writes them into the finished programs, so a
//! release of source that's built already compiles nothing again. A developer's build has neither.
//! This file stands alone, so the release scripts' tests can compile it by itself.

use std::{ptr, sync::OnceLock};

/// What the stamper looks for, once in each program, and the room after it.
#[repr(C)]
struct Stamp {
    mark: [u8; 24],
    commit: [u8; 12],
    version: [u8; 36],
}

#[used]
static STAMP: Stamp = Stamp { mark: *b"kuvo-release-stamp-v1:::", commit: [b'-'; 12], version: [b'-'; 36] };

/// What was written: the commit's first 12 digits, and the version.
fn written() -> &'static (Option<String>, Option<String>) {
    static WRITTEN: OnceLock<(Option<String>, Option<String>)> = OnceLock::new();
    WRITTEN.get_or_init(|| {
        // SAFETY: STAMP is an initialized, immutable static of plain bytes. Volatile, or the
        // compiler puts the bytes it knows here in place of the ones in the finished program.
        let Stamp { commit, version, .. } = unsafe { ptr::read_volatile(&STAMP) };
        (text(&commit), text(&version))
    })
}

/// A field's text, padded with dashes at its end. None while nothing was written.
fn text(field: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(field).ok()?.trim_end_matches('-');
    (!text.is_empty()).then(|| text.to_owned())
}

/// The first 12 digits of the commit this release was built from.
pub fn commit() -> Option<&'static str> {
    written().0.as_deref()
}

/// This release's version.
pub fn version() -> Option<&'static str> {
    written().1.as_deref()
}
