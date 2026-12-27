//! Platform facts, process ownership, local IPC, and file watching.

#[macro_use]
extern crate kuvo_log;

pub mod chrome;
pub mod clock;
pub mod disk_usage;
pub mod display;
pub mod files;
pub mod given_path;
pub mod git;
pub mod ipc;
pub mod keychain;
pub mod locale;
pub mod mac_box;
pub mod machine;
pub mod open_file;
pub mod platform;
pub mod ssh_address;

pub mod power;
pub mod process;
pub mod rental;
pub mod pty;
pub mod threads;
pub mod usage_server;
pub mod timer_fires;
pub mod watch;
pub mod watch_live;

#[cfg(windows)]
pub mod windows;

pub mod trash;
pub mod usage_computer;
