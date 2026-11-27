//! OpenCode's titles for its sessions, which are the conversations' titles. A title belongs to the
//! conversation, not to a turn, so OpenCode's word for one is taken whenever it comes: from its
//! server's events while it runs, turn or no turn. As a turn ends, the title is also read from its
//! session, in case the event went unheard.

use std::{io, sync::Arc};

use reqwest::Method;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use super::server::{Event, Kind, Server};
use crate::{feed::Feed, session_store::SessionStore};

/// Where OpenCode's titles go: the conversations, and the agents' feed that says so.
pub(super) struct Titles {
    server: Server,
    store: SessionStore,
    feed: std::sync::OnceLock<Feed>,
}

impl Titles {
    /// Follows the server's events for as long as the box runs.
    pub(super) fn follow(server: Server, store: SessionStore) -> Arc<Self> {
        let titles = Arc::new(Self {
            server,
            store,
            feed: std::sync::OnceLock::new(),
        });
        let mut events = titles.server.events();
        let following = titles.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => following.heard(&event).await,
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
        });
        titles
    }

    /// Where a conversation renamed is said.
    pub(super) fn tell(&self, feed: Feed) {
        let _ = self.feed.set(feed);
    }

    async fn heard(&self, event: &Event) {
        let Some(native) = event.data["sessionID"].as_str() else {
            return;
        };
        let given = match event.kind {
            Kind::Renamed => event.data["title"].as_str().map(str::to_owned),
            // (A turn's end: what OpenCode titled it by then, in case its word went unheard.)
            Kind::Succeeded | Kind::Failed | Kind::Interrupted => None,
            _ => return,
        };
        if let Err(error) = self.titled(native, given).await {
            eprintln!("Kuvo could not take OpenCode's title for a conversation: {error}");
        }
    }

    /// The conversation OpenCode's session `native` is titled `given` (read from the session where
    /// none is given), where it has no title yet.
    async fn titled(&self, native: &str, given: Option<String>) -> io::Result<()> {
        let (session, header) = match self.store.read(native).await? {
            Some(header) => (native.to_owned(), header),
            None => {
                let Some(info) = self.session(native).await else {
                    return Ok(());
                };
                let Some(session) = info["metadata"]["kuvo"]["session"].as_str() else {
                    return Ok(());
                };
                let Some(header) = self.store.read(session).await? else {
                    return Ok(());
                };
                (session.to_owned(), header)
            }
        };
        let directory = header.directory().map(str::to_owned);
        if !untitled(&header.into_fields()) {
            return Ok(());
        }
        let given = match given {
            Some(given) => given,
            None => match self.session(native).await {
                Some(info) => info["title"].as_str().unwrap_or_default().to_owned(),
                None => return Ok(()),
            },
        };
        let Some(title) = own(&given) else {
            return Ok(());
        };
        let title = title.to_owned();
        let named = title.clone();
        let (send, took) = std::sync::mpsc::channel();
        self.store
            .change_header(&session, move |header| {
                if untitled(header) {
                    header.insert("title".into(), json!(named));
                    let _ = send.send(());
                }
            })
            .await?;
        if took.try_recv().is_ok()
            && let Some(feed) = self.feed.get()
        {
            feed.emit_from(
                "session.renamed",
                json!({ "sessionID": session, "title": title }),
                directory,
            );
        }
        Ok(())
    }

    /// OpenCode's session as it has it, while its server runs (never started for it).
    async fn session(&self, native: &str) -> Option<Value> {
        let used = self.server.use_running().await?;
        let info = used
            .call(Method::GET, &format!("api/session/{native}"), None, None)
            .await
            .ok()?;
        Some(info["data"].clone())
    }
}

fn untitled(header: &serde_json::Map<String, Value>) -> bool {
    header
        .get("title")
        .and_then(Value::as_str)
        .is_none_or(|title| title.trim().is_empty())
}

/// A title OpenCode gave, not one of its placeholders ("New session - …").
fn own(title: &str) -> Option<&str> {
    let title = title.trim();
    let placeholder = title == "New session"
        || ["New session - ", "Child session - "]
            .iter()
            .any(|start| title.starts_with(start));
    (!title.is_empty() && !placeholder).then_some(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_placeholders_are_no_title() {
        assert_eq!(own(" Scripted title "), Some("Scripted title"));
        for placeholder in [
            "",
            "New session",
            "New session - 2026-11-27T05:00:00.000Z",
            "Child session - 2026",
        ] {
            assert_eq!(own(placeholder), None, "{placeholder}");
        }
    }
}
