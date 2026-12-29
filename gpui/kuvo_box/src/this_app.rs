//! Which Kuvo this app is: its version, and the commit it was built from.
//!
//! The Mac's release app has neither compiled in. They're written into the finished program before it's
//! signed (`scripts/build-mac-program.sh`), as into the box's (its `build_stamp.rs`, the same file), so a
//! release of source that's compiled already compiles nothing again. Windows's and Linux's apps, and a
//! local Mac build, have theirs compiled in.

#[path = "../../../box/crates/kuvo_keeper/src/build_stamp.rs"]
mod build_stamp;

/// This app's version. None in a developer's build (`cargo run`).
pub fn version() -> Option<&'static str> {
    build_stamp::version().or(option_env!("KUVO_APP_VERSION"))
}

/// The first 12 digits of the commit a Mac release was built from.
pub fn commit() -> Option<&'static str> {
    build_stamp::commit()
}
