//! A tool-free one-off answer through a disposable ACP session.

use super::{Conversation, Shared};
use crate::{
    generate::{Collect, OneOff, prompt_input},
    session::{ModelRef, SessionContext, Thread},
};
use std::{
    io,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const ANSWER: Duration = Duration::from_secs(120);
const CLOSE: Duration = Duration::from_secs(15);

pub(super) async fn answer(
    shared: Arc<Shared>,
    prompt: String,
    model: Option<ModelRef>,
    stop: CancellationToken,
) -> io::Result<OneOff> {
    let folder = crate::generate::folder(&shared.home)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let session = format!("ses_precheck_{id}");
    let message = format!("msg_precheck_{id}");
    let context = SessionContext {
        session_id: session,
        directory: folder,
        state: Default::default(),
        background: Default::default(),
        person_waits: Default::default(),
        own_turns: Default::default(),
        completion_inbox: None,
    };
    let conversation = Conversation::spawn(shared.clone(), None, 0, context);
    let sink = Collect::new();
    let model = model.unwrap_or_else(|| ModelRef {
        provider: shared.provider.clone(),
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
    let _ = tokio::time::timeout(CLOSE, conversation.close(false)).await;
    answer.map(OneOff::from)
}
