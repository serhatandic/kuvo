//! One ordinary agent turn, after ownership is committed. A missing
//! completion is never taken as a success or grounds to repeat a turn.
use super::*;

fn stopped() -> io::Error {
    io::Error::other(
        "Combining stopped. Try again, or use Undo to take out the changes already here.",
    )
}

fn unavailable_model() -> io::Error {
    io::Error::other(
        "The agent couldn’t finish combining the files. Sign in or choose an available model, then try again.",
    )
}

impl Placements {
    pub(in crate::work::placements::trip::transfer) fn combine(&self, id: &str) {
        let Ok(at) = root(&self.home, id) else { return };
        if !matches!(
            journal(&at).map(|s| s.result),
            Ok(Resolution::Combining { .. })
        ) || self
            .home
            .join("run/moves")
            .join(format!("{id}.json"))
            .try_exists()
            .unwrap_or(true)
        {
            return;
        }
        // Activation, recovery and Try Again can all reach the same turn.
        let lock = match try_file_lock(&at.join("combine.lock")) {
            Ok(lock) => lock,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(e) => {
                let _ = resolve(&at, Resolution::Wait(e.to_string()));
                self.told.send_modify(|n| *n = n.wrapping_add(1));
                return;
            }
        };
        let places = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            let result = places.combine_turn(&id).await;
            if let Err(why) = result {
                if matches!(
                    journal(&at).map(|s| s.result),
                    Ok(Resolution::Combining { .. })
                ) {
                    let _ = resolve(&at, Resolution::Wait(why.to_string()));
                }
            } else if let Ok(row) = record(&at) {
                places.release(row.sessions);
            }
            drop(lock);
            places.told.send_modify(|n| *n = n.wrapping_add(1));
        });
    }

    async fn combine_turn(&self, id: &str) -> io::Result<()> {
        let (at, base, kept, landing) = job(&self.home, id)?;
        let row = record(&at)?;
        let session = row.sessions.first().ok_or_else(damaged)?;
        let Resolution::Combining { started } = journal(&at)?.result else {
            return Ok(());
        };
        if !self
            .current_trip(session)?
            .is_some_and(|(current, _)| current == id)
            || files::read(&marker(&self.home, &kept))?.as_deref() != Some(id.as_bytes())
            || !same_folder(&row.folder, &kept.identity)?
        {
            return Err(changed_home());
        }
        inputs(&base, &at)?;
        let Some((Action::Land, report, true)) = landing.report()? else {
            return Err(stopped());
        };
        if report.conflicts.is_empty() {
            return resolve(&at, Resolution::Accepted);
        }
        if started {
            return Err(stopped());
        }
        let engine = self.engine.get().ok_or_else(unavailable_model)?;
        let source = engine.agent_source().ok_or_else(unavailable_model)?;
        let mut events = engine.agent_events().ok_or_else(unavailable_model)?;
        if engine.session_running(session) {
            return Err(io::Error::other(
                "Wait for this session to finish its turn, then try again.",
            ));
        }
        let message = engine.letter_id().map_err(|_| stopped())?;
        let text = format!(
            "Combine the project files that changed on both computers. The project is at {}. \
             The originals are under {} and the versions from the other computer are under {}. \
             Paths relative to those folders are {}. A missing version means the file was absent. \
             Read the current files again before editing. Keep work from both sides and edit only \
             the named files directly in the project. Other changes have already landed. \
             Leave the saved versions alone. Do not commit. Tell the person what you combined.",
            row.folder.display(),
            at.join("landing/before").display(),
            at.join("landing/away").display(),
            serde_json::to_string(&report.conflicts)?
        );
        if text.len() > 128 * 1024 {
            return Err(io::Error::other(
                "There are too many files for one turn. Both versions are safe.",
            ));
        }
        // A crash after submitting an ordinary turn is ambiguous. Let the
        // person retry rather than issuing the same turn twice on restart.
        resolve(&at, Resolution::Combining { started: true })?;
        source
            .prompt(
                session,
                kuvo_engine::AgentPrompt {
                    id: message,
                    text,
                    metadata: None,
                },
            )
            .await
            .map_err(|_| unavailable_model())?;
        loop {
            let event = events.recv().await.map_err(|_| stopped())?;
            if event.session != *session {
                continue;
            }
            match event.kind {
                "session.execution.succeeded" => break,
                "session.execution.failed" => return Err(unavailable_model()),
                "session.execution.interrupted" | "session.deleted" => return Err(stopped()),
                _ => (),
            }
        }
        if !engine
            .agent_turn_ended(session, Duration::from_secs(30))
            .await
        {
            return Err(stopped());
        }
        let _folder = engine.folders().enter(&row.folder).await?;
        let home = self.home.clone();
        let id = id.to_owned();
        blocking(move || {
            let _guard = write_guard(&home, &kept)?;
            if files::read(&marker(&home, &kept))?.as_deref() != Some(id.as_bytes())
                || !matches!(
                    journal(&at)?.result,
                    Resolution::Combining { started: true }
                )
            {
                return Err(stopped());
            }
            landing.combined()?;
            resolve(&at, Resolution::Accepted)
        })
        .await
    }
}
