//! Kuvo's analytics: the published list of events, and what sends them.

#[macro_use]
extern crate kuvo_log;

pub mod catalog;
pub mod classify;
pub mod limits;
pub mod origins;
pub mod routines;
pub mod send;
pub mod steps;
pub mod store;
pub mod tasks;
pub mod values;

pub use catalog::{Event, Spec, check};
pub use send::{Analytics, Config, SetupSwitch, Status, Why, pages_opened, pending_off_stands, record};
pub use store::{PendingOff, Taken as OffTaken};
