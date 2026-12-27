//! What's known of each message offered here, so that offered again it's taken once and gets the
//! answer it got: a row from before anything is done with it (`messages::done`). Once answered it
//! has that and what tells the message, not its words and files another time.

use std::{io, sync::Arc};

use kuvo_store::{
    messages::{Messages, done::{self, DRAFT, Made, Row, SEND}},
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
            Self::Draft => DRAFT,
            Self::Send => SEND,
        }
    }
}

/// One message's row.
pub(crate) struct Receipt {
    messages: Arc<Messages>,
    of: Of,
    key: String,
    /// By the message's ID.
    made: Made,
}

impl Receipt {
    pub(crate) fn new(engine: &Engine, of: Of, session: &str, id: &str) -> Self {
        Self { messages: Messages::of(&engine.home), of, key: disk::key(session, id), made: Made::of(id) }
    }

    pub(crate) async fn read(&self) -> io::Result<Option<Row>> {
        let (kind, key) = (self.of.kind(), self.key.clone());
        self.messages.read(move |db| done::find(db, kind, &key)).await
    }

    /// Whether it may have been taken though nothing here knows of it (`done::refusal`).
    pub(crate) async fn may_be_forgotten(&self) -> io::Result<bool> {
        let (kind, made) = (self.of.kind(), self.made);
        self.messages.read(move |db| Ok(done::refusal(db, kind, made)?.is_some())).await
    }

    /// Keeps what it `begun` with until it's answered. One that's known stays as it is.
    pub(crate) async fn begin(&self, digest: Option<String>, begun: &impl Serialize) -> io::Result<()> {
        let (kind, key, made) = (self.of.kind(), self.key.clone(), self.made);
        let begun = serde_json::to_value(begun)?;
        self.messages.change(move |db| done::begin(db, kind, &key, digest.as_deref(), &begun, made)).await
    }

    pub(crate) async fn answer(&self, digest: Option<String>, answer: Value) -> io::Result<()> {
        let (kind, key, made) = (self.of.kind(), self.key.clone(), self.made);
        self.messages.change(move |db| done::answer(db, kind, &key, digest.as_deref(), &answer, now_ms(), made)).await
    }

    /// It was taken back: its ID can be sent again.
    pub(crate) async fn forget(&self) -> io::Result<()> {
        let (kind, key) = (self.of.kind(), self.key.clone());
        self.messages.change(move |db| done::forget(db, kind, &key)).await
    }
}
