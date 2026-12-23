//! The built-in browser's records and routes, owned by this computer.
pub(crate) mod downloads;
mod history;
mod help;
pub mod identity;
pub mod install;
mod locale;
pub mod manager;
pub(crate) mod settings;
pub mod tools;

pub fn register(routes: &mut kuvo_server::Registry, home: &std::path::Path) {
    settings::register(routes, home);
    history::register(routes, home);
}

/// Whether a client answering a sign-in may be offered explicit saving.
pub fn offers_to_save(home: &std::path::Path, host: &str) -> bool {
    settings::offers_to_save(&home.join("browser"), host)
}
