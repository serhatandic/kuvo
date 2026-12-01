//! Platform facts, process ownership, local IPC, file watching and sandbox launchers.

pub mod disk_usage;
pub mod files;
pub mod git;
pub mod ipc;
pub mod keychain;
pub mod platform;
pub mod ssh_address;

pub mod power;
pub mod process;
pub mod pty;
pub mod usage_server;
pub mod sandbox;
pub mod timer_fires;
pub mod watch;
pub mod watch_live;

#[cfg(windows)]
pub mod windows;

pub mod trash;
pub mod usage_computer;
