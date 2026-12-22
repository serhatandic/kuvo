//! Native tray surfaces. The resident supplies complete menu snapshots and opens selections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Idle,
    Working,
    Waiting,
    Offline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    App,
    Session { computer: String, session: String },
    /// Close the app, and stop Kuvo on this computer until it's opened again.
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Header(String),
    Entry(String, Target),
    /// One that asks before it's done: a dialog on Windows. Linux has none to give a tray, so there it
    /// opens on what it asks, with the button under it.
    Ask(String, Question, Target),
    Separator,
}

/// What a row asks first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    /// What comes of it, a line each.
    pub lines: Vec<String>,
    pub button: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    pub mark: Mark,
    pub tooltip: String,
    pub rows: Vec<Row>,
}

use tokio::sync::{mpsc, watch};
#[cfg(any(windows, target_os = "linux"))]
mod icon;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
pub use linux::display_environment;

pub async fn run(
    menus: watch::Receiver<Option<Menu>>,
    actions: mpsc::Sender<Target>,
    available: watch::Sender<Option<bool>>,
) {
    #[cfg(windows)]
    windows::run(menus, actions, available).await;
    #[cfg(target_os = "linux")]
    linux::run(menus, actions, available).await;
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = (menus, actions, available);
}
