//! Once the provider returns, only the conversation can restore the open card.
//! The existing message line and immutable replies remain the answer authority.
use super::*;
use kuvo_store::files;

#[derive(serde::Serialize, serde::Deserialize)]
struct Card {
    turn: String,
    at: u64,
    question: QuestionAsk,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    child: Option<String>,
}

const FOLDER: &str = "open-questions-v1";

fn path(root: &Path, key: &AskKey) -> io::Result<PathBuf> {
    if !crate::session_store::valid_id(&key.session) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let message = key.posted_message();
    Ok(root
        .join(&key.session)
        .join(FOLDER)
        .join(format!("{message}.json")))
}

pub(super) async fn post(
    sessions: Option<&Path>,
    pending: &mut BTreeMap<AskKey, Pending>,
    key: AskKey,
    question: QuestionAsk,
    child: Option<String>,
) -> io::Result<()> {
    if pending.contains_key(&key) {
        return Ok(());
    }
    let ask = Ask::Question(question.clone());
    let at = ask_time(sessions, &key, true).await;
    if let Some(root) = sessions {
        let file = path(root, &key)?;
        let folder = root.join(&key.session);
        let lock = root.join(format!(".{}.lock", key.session));
        let card = Card {
            turn: key.turn.clone(),
            child: child.clone(),
            at,
            question,
        };
        tokio::task::spawn_blocking(move || {
            let _guard = crate::session_store::lock_conversation(&lock, &folder)?;
            if !folder.join("session.json").is_file() {
                return Err(ErrorKind::NotFound.into());
            }
            files::write_secret(&file, &serde_json::to_vec(&card)?)
        })
        .await??;
    }
    pending.insert(
        key,
        Pending {
            settlement: Some(Settlement::default()),
            child,
            ask,
            at,
            policy: None,
            answer: None,
        },
    );
    Ok(())
}

pub(super) async fn remove(root: &Path, key: &AskKey) -> io::Result<()> {
    match tokio::fs::remove_file(path(root, key)?).await {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) async fn forget(root: &Path, key: &AskKey) {
    if let Err(error) = remove(root, key).await {
        eprintln!("Kuvo could not remove an answered question: {error}");
    }
}

pub(super) async fn restore(root: &Path, pending: &mut BTreeMap<AskKey, Pending>) {
    let mut sessions = match tokio::fs::read_dir(root).await {
        Ok(entries) => entries,
        Err(_) => return,
    };
    while let Ok(Some(folder)) = sessions.next_entry().await {
        let Some(session) = folder.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !crate::session_store::valid_id(&session) {
            continue;
        }
        let Ok(mut files) = tokio::fs::read_dir(folder.path().join(FOLDER)).await else {
            continue;
        };
        if !tokio::fs::try_exists(folder.path().join("session.json"))
            .await
            .unwrap_or(false)
        {
            continue;
        }
        while let Ok(Some(file)) = files.next_entry().await {
            let Ok(bytes) = tokio::fs::read(file.path()).await else {
                continue;
            };
            let Ok(card) = serde_json::from_slice::<Card>(&bytes) else {
                continue;
            };
            let key = AskKey {
                session: session.clone(),
                turn: card.turn,
                id: card.question.id.clone(),
            };
            if path(root, &key).ok().as_ref() != Some(&file.path()) {
                continue;
            }
            let ask = Ask::Question(card.question);
            let target = card.child.as_deref().unwrap_or(&key.session);
            match replies::read(Some(root), &key, &ask, Some(target)).await {
                Ok(None) => {
                    pending.insert(
                        key,
                        Pending {
                            settlement: Some(Settlement::default()),
                            ask,
                            at: card.at,
                            child: card.child,
                            policy: None,
                            answer: None,
                        },
                    );
                }
                Ok(Some(_)) => forget(root, &key).await,
                Err(error) => eprintln!("Kuvo could not restore a question: {error}"),
            }
        }
    }
}
