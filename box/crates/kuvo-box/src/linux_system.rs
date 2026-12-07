//! What a Linux system has, for what's said in a terminal. Nothing here changes the system: a person runs
//! the command.

pub use kuvo_installed_app::linux::lacks::{Packages, lacks, lacks_words};

/// What to do for Kuvo to start again after a restart, where this system's cron doesn't run to start
/// it; none where it does.
pub fn cron_words(here: &str) -> Option<(String, String)> {
    if kuvo_keeper::crontab::runs() {
        return None;
    }
    let command = match Packages::here() {
        Some(Packages::Apt) => "sudo apt install cron && sudo systemctl enable --now cron".to_owned(),
        Some(Packages::Dnf) => "sudo dnf install cronie && sudo systemctl enable --now crond".to_owned(),
        Some(Packages::Pacman) => "sudo pacman -S cronie && sudo systemctl enable --now cronie".to_owned(),
        Some(Packages::Zypper) => "sudo zypper install cronie && sudo systemctl enable --now cron".to_owned(),
        None => String::new(),
    };
    Some((format!("Kuvo won’t start by itself when {here} restarts: cron starts it, and isn’t running here. Turn it on, then run this again."), command))
}
