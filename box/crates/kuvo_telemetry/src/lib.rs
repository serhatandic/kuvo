//! Kuvo's analytics: the published list of events, and what sends them.

pub mod catalog;
pub mod values;

pub use catalog::{Event, Spec, check};
