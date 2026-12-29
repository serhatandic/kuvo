//! The shared Rust contract for Kuvo routes. Transport and storage live outside this crate.

#[macro_use]
extern crate kuvo_log;

pub mod activity;
pub mod approval;
pub mod asleep;
pub mod bot_look;
pub mod bot_words;
pub mod bot_memory;
pub mod bot_page;
pub mod browser;
mod check;
pub mod display_words;
pub mod elicitation;
pub mod events;
pub mod feedback;
pub mod gate;
pub mod release_version;
pub mod group_chats;
pub mod update_menu;
#[doc(hidden)]
pub mod json;
pub mod later;
#[cfg(any(test, feature = "later-cases"))]
pub mod later_cases;
pub mod new_bot;
pub mod news;
pub mod notices;
pub mod paid;
pub mod project_starts;
pub mod queue_mentions;
pub mod shape;
pub mod section_lines;
pub mod session_menu;
pub mod session_unread;
pub mod settings_pages;
pub mod sign_in_return;
pub mod usage_limit;
pub mod version;
pub mod waiting;
pub mod welcome;

pub use check::{
    AnswerError, Lenient, PathValue, RelaySize, Route, ShapeError, check_answer, check_shape, conform_answer, conform_shape,
    route,
};
pub use routes::Refusal;

include!(concat!(env!("OUT_DIR"), "/features.rs"));

/// Generated request and answer types, grouped by method and route pattern.
pub mod routes {
    include!(concat!(env!("OUT_DIR"), "/routes.rs"));
}

#[cfg(test)]
mod later_tests;
#[cfg(test)]
mod tests;

/// Generated identity and request body for a method and path.
pub trait RouteSpec: Send + Sync + 'static {
    type Body: serde::de::DeserializeOwned + Send;
    const ROUTE: &'static Route;
}

/// A declared status whose response body is JSON.
pub trait JsonStatus<const STATUS: u16>: RouteSpec {
    type Body: serde::Serialize;
}

/// A declared status whose response body is an opaque byte sequence.
pub trait ByteStatus<const STATUS: u16>: RouteSpec {}
