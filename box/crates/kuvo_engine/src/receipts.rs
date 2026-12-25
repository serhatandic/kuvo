//! What's known of each message offered here, so that offered again it's taken once and gets the
//! answer it got: a row from before anything is done with it (`messages::done`). Once answered it
//! has that and what tells the message, not its words and files another time.

use std::{io, sync::Arc};

use kuvo_store::{
    messages::{Messages, done::{self, Row}},
    now_ms,
};
use serde::Serialize;
use serde_json::Value;

use crate::{Engine, disk};

/// A message has a row for each of the ways it's offered.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Of {
    /// As the composer has it, before it's known what it is (`typed`).
    Draft,
    /// As its conversation gets it (`send`).
    Send,
}

impl Of {
    fn kind(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Send => "send",
        }
    }
}

/// One message's row.
pub(crate) struct Receipt {
    messages: Arc<Messages>,
    of: Of,
    key: String,
}

impl Receipt {
    pub(crate) fn new(engine: &Engine, of: Of, session: &str, id: &str) -> Self {
        Self { messages: Messages::of(&engine.home), of, key: disk::key(session, id) }
    }

    pub(crate) async fn read(&self) -> io::Result<Option<Row>> {
        let (kind, key) = (self.of.kind(), self.key.clone());
        self.messages.read(move |db| done::find(db, kind, &key)).await
    }

    /// Keeps what it `begun` with until it's answered. One that's known stays as it is.
    pub(crate) async fn begin(&self, digest: Option<String>, begun: &impl Serialize) -> io::Result<()> {
        let (kind, key) = (self.of.kind(), self.key.clone());
        let begun = serde_json::to_value(begun)?;
        self.messages.change(move |db| done::begin(db, kind, &key, digest.as_deref(), &begun)).await
    }

    pub(crate) async fn answer(&self, digest: Option<String>, _: &impl Serialize, answer: Value) -> io::Result<()> {
        let (kind, key) = (self.of.kind(), self.key.clone());
        self.messages.change(move |db| done::answer(db, kind, &key, digest.as_deref(), &answer, now_ms())).await
    }

    /// It was taken back: its ID can be sent again.
    pub(crate) async fn forget(&self) -> io::Result<()> {
        let (kind, key) = (self.of.kind(), self.key.clone());
        self.messages.change(move |db| done::forget(db, kind, &key)).await
    }
}
