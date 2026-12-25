//! A tool-free one-off answer from Cursor's SDK in a disposable sidecar call.

use super::{Shared, projection, worker};
use crate::{
    generate::OneOff,
    session::ModelRef,
};
use serde_json::json;
use std::{
    io,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const ANSWER: Duration = Duration::from_secs(120);

pub(super) async fn answer(
    shared: Arc<Shared>,
    prompt: String,
    model: Option<ModelRef>,
    stop: CancellationToken,
) -> io::Result<OneOff> {
    let Some((api_key, credential)) = shared.api_key() else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Sign in to Grok Build in Settings › Accounts.",
        ));
    };
    let Some(model) = model.filter(|model| model.id != "default") else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Grok Build needs a model for a one-off answer.",
        ));
    };
    let selection = {
        let cat = shared.current_catalog(&api_key, &credential, false).await?;
        shared.validated_selection(&cat, &model)?
    };
    let (bun, runtime_dir) = shared.ensure_runtime().await?;
    let scratch = shared.home.run().join("agents/tmp");
    kuvo_store::files::private_folder(&scratch)?;
    let notes = tempfile::tempdir_in(&scratch)?;
    let store = notes.path().join("store");
    let folder = crate::generate::folder(&shared.home)?;
    std::fs::create_dir_all(&store)?;
    let params = json!({
        "apiKey": api_key,
        "model": selection,
        "cwd": folder.to_string_lossy(),
        "store": store.to_string_lossy(),
        "prompt": prompt,
    });
    let mut env = shared.environment();
    worker::keep_data_in(&mut env, notes.path().join("data"));
    let result = worker::call_stoppable(
        bun.executable().to_owned(),
        runtime_dir,
        env,
        "answer",
        params,
        ANSWER,
        stop,
    )
    .await?
    .map_err(|error| {
        let details = error.details();
        io::Error::other(projection::classify_error(error.message, &details, &model.id, kuvo_store::now_ms_u64()).message)
    })?;
    let text = result["text"].as_str().unwrap_or_default();
    if text.trim().is_empty() {
        Err(io::Error::other("Grok Build didn't answer."))
    } else {
        Ok(text.to_owned().into())
    }
}
