//! One ordinary agent turn, after ownership is committed. A missing
//! completion is never taken as a success or grounds to repeat a turn.
use super::*;
use kuvo_os::files::plain_directory;

pub(super) fn stopped() -> io::Error {
    io::Error::other(
        "Combining stopped. Try again, or use Undo to take out the changes already here.",
    )
}

fn unavailable_model() -> io::Error {
    io::Error::other(
        "The agent couldn’t finish combining the files. Sign in or choose an available model, then try again.",
    )
}

async fn withdraw(
    source: &dyn kuvo_engine::AgentSessionSource,
    session: &str,
    owns: impl Fn(&str, &Value) -> bool,
) -> io::Result<()> {
    for item in source.line(session).await?.unwrap_or_default() {
        let Some(turn) = item["id"].as_str() else {
            continue;
        };
        if !item["revision"].is_null() || item["editHold"] == true || !owns(turn, &item) {
            continue;
        }
        if source.take_back(session, turn).await? == kuvo_engine::AgentTakeBack::Busy {
            return Err(stopped());
        }
    }
    Ok(())
}

// Shutdown can save Wait after the inbox closes, or leave Combining in
// the journal. In both cases each request still has its own attempt folder.
fn requested_here(attempts: &Path, turn: &str, item: &Value) -> bool {
    let kuvo = &item["payload"]["metadata"]["kuvo"];
    if kuvo["person"] != false
        || kuvo["note"]["from"] != "Kuvo"
        || !turn.starts_with("msg_")
        || !valid(turn)
        || turn.contains('/')
    {
        return false;
    }
    let folder = attempts.join(turn);
    fs::symlink_metadata(&folder).is_ok_and(|m| plain_directory(&folder, &m))
}

impl Placements {
    // Keep the worker out until land() records the decision. Readers can
    // still see a stopped turn while Retry or Undo takes it out of the inbox.
    pub(super) async fn retire_attempt(
        &self,
        at: &Path,
        row: &Record,
    ) -> io::Result<kuvo_store::locks::FileLock> {
        let path = at.join("combine.lock");
        let lock = blocking(move || {
            kuvo_store::locks::shared_file_lock_within(&path, Duration::from_secs(2))
        })
        .await?;
        let attempts = at.join("landing/combine");
        if matches!(journal(at)?.result, Resolution::Wait(_))
            && fs::symlink_metadata(&attempts).is_ok_and(|m| plain_directory(&attempts, &m))
            && let Some(source) = self.engine.get().and_then(|e| e.agent_source())
            && let Some(session) = row.sessions.first()
        {
            withdraw(source.as_ref(), session, |turn, item| {
                requested_here(&attempts, turn, item)
            })
            .await?;
        }
        Ok(lock)
    }

    pub(in crate::work::placements::trip::transfer) fn combine(&self, id: &str) {
        let Ok(at) = root(&self.home, id) else { return };
        if !matches!(journal(&at).map(|s| s.result), Ok(Resolution::ToCombine))
            || self
                .home
                .join("run/moves")
                .join(format!("{id}.json"))
                .try_exists()
                .unwrap_or(true)
        {
            return;
        }
        let places = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            // A reader checking the previous turn can hold this lock too.
            // Only the journal can tell us another worker took the request.
            let lock = loop {
                let path = at.join("combine.lock");
                let claim = blocking(move || {
                    kuvo_store::locks::file_lock_within(&path, Duration::from_secs(2))
                })
                .await;
                if !matches!(journal(&at).map(|s| s.result), Ok(Resolution::ToCombine)) {
                    return;
                }
                match claim {
                    Ok(lock) => break lock,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(e) => {
                        let _ = resolve(&at, Resolution::Wait(e.to_string()));
                        if let Ok(row) = record(&at) {
                            places.release(row.sessions);
                        }
                        places.told.send_modify(|n| *n = n.wrapping_add(1));
                        return;
                    }
                }
            };
            let result = places.combine_turn(&id).await;
            if let Err(why) = result {
                if matches!(
                    journal(&at).map(|s| s.result),
                    Ok(Resolution::ToCombine | Resolution::Combining { .. } | Resolution::Pending)
                ) {
                    let _ = resolve(&at, Resolution::Wait(why.to_string()));
                }
            }
            drop(lock);
            if let Ok(row) = record(&at) {
                places.release(row.sessions);
            }
            places.told.send_modify(|n| *n = n.wrapping_add(1));
        });
    }

    async fn combine_turn(&self, id: &str) -> io::Result<()> {
        let (at, base, kept, landing) = job(&self.home, id)?;
        let row = record(&at)?;
        let session = row.sessions.first().ok_or_else(damaged)?;
        if !self
            .current_trip(session)?
            .is_some_and(|(current, _)| current == id)
            || files::read(&marker(&self.home, &kept))?.as_deref() != Some(id.as_bytes())
            || !same_folder(&row.folder, &kept.identity)?
        {
            return Err(changed_home());
        }
        inputs(&base, &at)?;
        if journal(&at)?.action != Action::Land {
            return Err(stopped());
        }
        let engine = self.engine.get().cloned();
        let (landing, attempt) = blocking(move || {
            let attempt = landing.offer(|| {
                engine
                    .as_ref()
                    .ok_or_else(unavailable_model)?
                    .letter_id()
                    .map_err(|_| stopped())
            })?;
            Ok((landing, attempt))
        })
        .await?;
        let Some(attempt) = attempt else {
            return resolve(&at, Resolution::Accepted);
        };
        let engine = self.engine.get().ok_or_else(unavailable_model)?;
        let source = engine.agent_source().ok_or_else(unavailable_model)?;
        let message = attempt.turn.clone();
        let names = attempt.names();
        let paths = &attempt.folder;
        let text = format!(
            "Combine the project files that changed on both computers. Keep work from both sides. \
             Read only the named files in these three input folders. Before is the common version \
             (empty for a new file), here is the home version, and away is the returning version.\n{}\n\
             Paths relative to each folder are {}. Write each combined file only under result at \
             its relative path. You can copy one side intact, including pictures. If you cannot \
             combine a file, leave it out and tell the person. Leave the project and inputs untouched. \
             Kuvo will apply your results. Do not commit.",
            json!({"before":paths.join("before"),"here":paths.join("here"),"away":paths.join("away"),"result":paths.join("result")}),
            serde_json::to_string(&names)?
        );
        if text.len() > 128 * 1024 {
            return Err(io::Error::other(
                "There are too many files for one turn. Both versions are safe.",
            ));
        }
        let events = engine.agent_events().ok_or_else(unavailable_model)?;
        if engine.session_running(session) {
            return Err(io::Error::other(
                "Wait for this session to finish its turn, then try again.",
            ));
        }
        resolve(
            &at,
            Resolution::Combining {
                turn: message.clone(),
            },
        )?;
        let count = names.len();
        let noun = if count == 1 { "file" } else { "files" };
        let line = format!("Combine {count} {noun} that changed on both computers");
        let kuvo = json!({ "person": false, "note": { "from": "Kuvo", "line": line } });
        // Queue a distinct turn even if another starts just after the idle check.
        source
            .put_in_line(
                session,
                kuvo_engine::AgentLinePrompt {
                    id: message.clone(),
                    text,
                    files: Vec::new(),
                    queue: true,
                    send_now: false,
                    metadata: Some(serde_json::Map::from_iter([("kuvo".into(), kuvo)])),
                },
            )
            .await
            .map_err(|_| unavailable_model())?;
        if let Err(why) = completion(events, session, &message).await {
            // If the inbox is already closed, Retry or Undo will retire it.
            let _ = withdraw(source.as_ref(), session, |turn, _| turn == message).await;
            return Err(why);
        }
        let _folder = engine.folders().enter(&row.folder).await?;
        let home = self.home.clone();
        let id = id.to_owned();
        blocking(move || {
            let _guard = write_guard(&home, &kept)?;
            if files::read(&marker(&home, &kept))?.as_deref() != Some(id.as_bytes())
                || !matches!(
                    journal(&at)?.result,
                    Resolution::Combining { turn } if turn == message
                )
            {
                return Err(stopped());
            }
            landing.combined(attempt)?;
            resolve(&at, Resolution::Accepted)
        })
        .await
    }
}

async fn completion(
    mut events: kuvo_engine::AgentEvents,
    session: &str,
    turn: &str,
) -> io::Result<()> {
    loop {
        let event = events.recv().await.map_err(|_| stopped())?;
        if event.session != session {
            continue;
        }
        if event.kind == "session.deleted"
            || (event.data["inboxID"] == turn
                && (event.kind == "session.inbox.cancelled"
                    || (event.kind == "session.inbox.enqueued"
                        && event.data["item"]["delivery"] == "queue")))
        {
            return Err(stopped());
        }
        if event.data["turn"] != turn {
            continue;
        }
        match event.kind {
            "session.execution.succeeded" => break,
            "session.execution.failed" => return Err(unavailable_model()),
            "session.execution.interrupted" => return Err(stopped()),
            _ => (),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(hub: &kuvo_engine::AgentEventHub, turn: &str, kind: &'static str) {
        hub.send(kuvo_engine::AgentEvent {
            session: "ses_home".into(),
            kind,
            data: json!({"turn":turn}),
            sequence: None,
        });
    }

    #[test]
    fn only_a_kuvo_request_with_its_own_attempt_here_can_be_retired() {
        let attempts = tempfile::tempdir().unwrap();
        let here = attempts.path();
        fs::create_dir(here.join("msg_old")).unwrap();
        let note = json!({"person":false,"note":{"from":"Kuvo"}});
        let item = json!({"payload":{"metadata":{"kuvo":note}}});
        assert!(requested_here(here, "msg_old", &item));
        assert!(!requested_here(here, "msg_elsewhere", &item));
        assert!(!requested_here(here, "msg_old", &json!({"payload":{}})));
    }

    #[tokio::test]
    async fn only_the_requested_turn_can_finish_a_combine() {
        let hub = kuvo_engine::AgentEventHub::new();
        let events = hub.subscribe();
        end(&hub, "previous", "session.execution.succeeded");
        end(&hub, "requested", "session.execution.failed");
        assert!(completion(events, "ses_home", "requested").await.is_err());
        let events = hub.subscribe();
        end(&hub, "previous", "session.execution.failed");
        end(&hub, "requested", "session.execution.succeeded");
        completion(events, "ses_home", "requested").await.unwrap();
    }

    #[tokio::test]
    async fn a_cancelled_or_put_back_request_cannot_publish_a_late_success() {
        let hub = kuvo_engine::AgentEventHub::new();
        for kind in ["session.inbox.cancelled", "session.inbox.enqueued"] {
            let events = hub.subscribe();
            hub.send(kuvo_engine::AgentEvent {
                session: "ses_home".into(),
                kind,
                data: json!({"inboxID":"requested","item":{"delivery":"queue"}}),
                sequence: None,
            });
            end(&hub, "requested", "session.execution.succeeded");
            assert!(completion(events, "ses_home", "requested").await.is_err());
        }
        let events = hub.subscribe();
        end(&hub, "requested", "session.execution.interrupted");
        end(&hub, "requested", "session.execution.succeeded");
        assert!(completion(events, "ses_home", "requested").await.is_err());
    }

    #[tokio::test]
    async fn a_gap_before_the_requested_end_abandons_the_combine() {
        let hub = kuvo_engine::AgentEventHub::new();
        let events = hub.subscribe();
        end(&hub, "previous", "session.execution.succeeded");
        hub.missed();
        end(&hub, "requested", "session.execution.succeeded");
        assert!(completion(events, "ses_home", "requested").await.is_err());
    }
}
