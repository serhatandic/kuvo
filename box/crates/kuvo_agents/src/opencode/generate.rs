//! A tool-free one-off answer through a disposable OpenCode session.

use super::{
    carried::Carried,
    own_runs::OwnRuns,
    server::{self, Server},
    thread::Conversation,
};
use crate::{
    generate::{Collect, OneOff, prompt_input},
    session::{ModelRef, SessionContext, Thread},
    session_store::SessionStore,
};
use reqwest::Method;
use std::{
    io,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const ANSWER: Duration = Duration::from_secs(120);

pub(super) async fn answer(
    server: &Server,
    home: &kuvo_store::home::Home,
    provider: &str,
    prompt: String,
    model: Option<ModelRef>,
    stop: CancellationToken,
) -> io::Result<OneOff> {
    let scratch = home.run().join("agents/tmp");
    kuvo_store::files::private_folder(&scratch)?;
    let notes = tempfile::tempdir_in(&scratch)?;
    let folder = crate::generate::folder(home)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let session = format!("ses_precheck_{id}");
    let message = format!("msg_precheck_{id}");
    let carried = Arc::new(Carried::load(&notes.path().join("carried")));
    let own = OwnRuns::detached(
        server.clone(),
        SessionStore::new(notes.path().join("sessions")),
    );
    let context = SessionContext {
        session_id: session,
        directory: folder.clone(),
        state: Default::default(),
        background: Default::default(),
        person_waits: Default::default(),
        own_turns: Default::default(),
        completion_inbox: None,
    };
    let conversation = Conversation::new(
        server.clone(),
        context,
        Box::new(|_| Box::pin(async {})),
        carried,
        own,
    );
    let sink = Collect::new();
    let model = model.unwrap_or_else(|| ModelRef {
        provider: provider.to_owned(),
        id: "default".into(),
        variant: None,
    });
    let input = prompt_input(message, prompt, model);
    let answer = async {
        let turn = conversation.start(input, sink.clone()).await?;
        match sink.result(ANSWER, &stop).await {
            Ok(text) => Ok(text),
            Err(error) => {
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                ) {
                    let _ = turn.interrupt().await;
                }
                Err(error)
            }
        }
    }
    .await;
    let native = conversation.native().await;
    if let (Some(used), Some(native)) = (server.observe().await, native) {
        let _ = used
            .call(
                Method::DELETE,
                &format!("api/session/{}", server::encode(&native)),
                None,
                Some(&folder),
            )
            .await;
    }
    conversation.release().await;
    answer.map(OneOff::from)
}
