//! Kuvo's setup on Windows (`KuvoSetup.exe`): a small program with the app inside, that installs it
//! for one account, with no administrator and no questions, and opens it. Run again it updates or
//! repairs, keeping everything Kuvo keeps (that's in `.kuvo-code`, never in the app's folder).
//! It only puts the app there: this computer's Kuvo is set up by the app as it first opens, and
//! taken away by Remove Kuvo (`Kuvo.exe --uninstall`). `docs/architecture/windows-app.md`.

pub mod payload;

#[cfg(windows)]
pub mod install;
#[cfg(windows)]
pub mod system;
#[cfg(windows)]
pub mod window;
