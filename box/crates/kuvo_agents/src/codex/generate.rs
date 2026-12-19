//! A one-off answer from a read-only, ephemeral app-server thread.

use super::{
    citations,
    server::{Event, Route, Shared},
};
use crate::{rpc::RpcError, session::ModelRef};
use serde_json::json;
use std::{
    io,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};
use tokio::sync::mpsc;

const OPEN: Duration = Duration::from_secs(60);
const ANSWER: Duration = Duration::from_secs(120);

struct Routed {
    shared: Arc<Shared>,
    key: String,
}

impl Drop for Routed {
    fn drop(&mut self) {
        self.shared.routes().remove(&self.key);
        self.shared.note_activity();
    }
}

pub(super) async fn answer(
    shared: Arc<Shared>,
    prompt: &str,
    model: Option<&ModelRef>,
) -> io::Result<String> {
    let scratch = shared.program.home.run().join("agents/tmp");
    kuvo_store::files::private_folder(&scratch)?;
    let folder = tempfile::tempdir_in(scratch)?;
    let _used = shared.using();
    let server = shared.server().await?;
    let mut params = json!({"ephemeral":true,"cwd":folder.path(),"approvalPolicy":"never","sandbox":"read-only"});
    if let Some(model) = model.filter(|model| model.id != "default") {
        params["model"] = json!(model.id);
    }
    let started = server
        .rpc
        .request("thread/start", Some(params), Some(OPEN))
        .await?;
    let native = started["thread"]["id"]
        .as_str()
        .ok_or_else(|| io::Error::other("Codex didn't start a thread for the answer."))?
        .to_owned();
    let (events, mut heard) = mpsc::unbounded_channel();
    let key = format!("oneoff-{}", uuid::Uuid::new_v4().simple());
    shared.routes().insert(
        key.clone(),
        Route {
            native: Some(native.clone()),
            server: Some(server.id),
            busy: Arc::new(AtomicBool::new(true)),
            events,
        },
    );
    let _route = Routed {
        shared: shared.clone(),
        key,
    };
    shared.note_activity();
    let effort = model
        .and_then(|model| model.variant.as_deref())
        .unwrap_or("low");
    let mut turn_id = None::<String>;
    let result = async {
        let started = server.rpc.request("turn/start", Some(json!({
            "threadId":native,"input":[{"type":"text","text":prompt,"text_elements":[]}],"effort":effort,
        })), Some(OPEN)).await?;
        turn_id = started["turn"]["id"].as_str().map(str::to_owned);
        tokio::time::timeout(ANSWER, async {
            let mut text = String::new();
            while let Some(event) = heard.recv().await {
                match event {
                    Event::Notification { method, params, .. } if method == "item/completed"
                        && params["item"]["type"] == "agentMessage" =>
                    {
                        if let Some(words) = params["item"]["text"].as_str() { text = citations::plain(words); }
                    }
                    Event::Notification { method, params, .. } if method == "turn/completed" => {
                        return if params["turn"]["status"] == "completed" {
                            Ok(text.trim().to_owned())
                        } else {
                            Err(io::Error::other(params["turn"]["error"]["message"].as_str().unwrap_or("Codex couldn't answer.").to_owned()))
                        };
                    }
                    Event::Request { server, id, sequence, .. } => {
                        server.rpc.answer(crate::rpc::Asked { id, sequence }, Err(RpcError::new(-32601, "This one-off answer doesn't run tools."))).await;
                    }
                    Event::Stopped { .. } => return Err(io::Error::other("Codex stopped before it answered.")),
                    _ => {}
                }
            }
            Err(io::Error::other("Codex stopped before it answered."))
        }).await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Codex took too long to answer."))?
    }.await;
    if result
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::TimedOut)
        && let Some(turn_id) = turn_id
    {
        let _ = server
            .rpc
            .request(
                "turn/interrupt",
                Some(json!({"threadId":native,"turnId":turn_id})),
                Some(Duration::from_secs(10)),
            )
            .await;
    }
    let _ = server
        .rpc
        .request(
            "thread/unsubscribe",
            Some(json!({"threadId":native})),
            Some(Duration::from_secs(10)),
        )
        .await;
    result
}
