//! Telling this computer's box whether you're at it (`kuvo/at-computer/app`, PROTOCOL.md): said
//! when it changes, and again when the box asks, as the line to it opens.

use std::time::Duration;

use serde_json::json;

use crate::client::BoxClient;
use crate::error::Result;
use crate::line::{Said, Watch};
use crate::transport::Request;

/// How you stand at this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stands {
    Here,
    /// Not since `since` (Unix ms). `leaves`: your session, or the computer itself, is ending.
    Away { since: i64, leaves: bool },
    /// This system doesn't say.
    Unknown,
}

/// What's followed on this computer's line, for as long as this is kept.
pub struct Following(#[allow(dead_code)] Watch);

impl Following {
    pub(crate) fn new(watch: Watch) -> Self {
        Self(watch)
    }
}

impl BoxClient {
    /// `asks` hears each time the box wants to know how you stand, with how long after the last
    /// input nobody counts as being there. A box from before this never asks.
    pub fn follow_at_computer(&self, app: &str, asks: impl Fn(Duration) + Send + Sync + 'static) -> Following {
        Following(self.line().watch(format!("kuvo/at-computer/app/events?app={app}"), move |said| {
            if let Said::Data(said) = said
                && let Some(after) = said["idleAfter"].as_f64().filter(|after| *after > 0.)
            {
                asks(Duration::from_millis(after as u64));
            }
        }))
    }

    /// Says how you stand. "Away" is answered once your other computers were sent it, in two
    /// seconds at most. `offset`: this computer's clock in seconds ahead of UTC.
    pub fn say_at_computer(&self, app: &str, stands: Stands, offset: i64) -> Result<()> {
        let mut said = json!({ "app": app, "offset": offset, "state": match stands {
            Stands::Here => "here",
            Stands::Away { .. } => "away",
            Stands::Unknown => "unknown",
        } });
        if let Stands::Away { since, leaves } = stands {
            said["since"] = json!(since);
            if leaves {
                said["left"] = json!(true);
            }
        }
        self.done(&Request::post("kuvo/at-computer/app", said))
    }
}
