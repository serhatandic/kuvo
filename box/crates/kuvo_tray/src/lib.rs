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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Header(String),
    Entry(String, Target),
    Separator,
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
