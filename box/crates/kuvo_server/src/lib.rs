//! Shared routing, the resumable line, and local resident transports.

#[macro_use]
extern crate kuvo_log;

pub mod answers;
mod dispatch;
mod line;
mod local;
mod path;
mod resident;
pub mod socket;
pub mod ssh;
pub mod supervised;

pub use dispatch::{
    Access, Body, Caller, DispatchRequest, Dispatcher, JsonLine, LocalOrigin, Pairing, Refusal,
    Registry, Reply, RouteCall, RouteReply, SettingsRead, Transport, WeakDispatcher, rental_refusal,
};
pub use line::LineTiming;
pub use resident::{Resident, ServeRecord};
