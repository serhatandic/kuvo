//! Metadata updates preserve fields introduced by other box versions.

use super::{FORMAT, SessionStore, TRANSCRIPT, read_header};
use kuvo_store::{files, sqlite};
use serde_json::{Map, Value};
use std::{
    io::{self, ErrorKind},
    time::{Duration, SystemTime},
};

#[cfg(test)]
#[tokio::test]
async fn a_repeated_window_and_agent_state_leave_the_files_in_place() {
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let store = SessionStore::new(temp.path().to_owned());
    let id = "ses_window";
    let model = json!({"providerID":"test","id":"local"});
    let header = json!({"id":id,"model":model,"time":{"created":1},"location":{"directory":temp.path()}});
    store.create(header.as_object().unwrap().clone()).await.unwrap();
    let stamp = |name: &str| files::file_stamp(&temp.path().join(id).join(name)).unwrap().unwrap();
    let before = stamp("session.json");
    let save = || async {
        store.remember_listed_window(id, header.as_object().unwrap(), 8192);
        store.save_state(id, "codex-cli", json!({"nativeID":"one"}).as_object().unwrap().clone()).await.unwrap();
        (stamp("session.json"), stamp("agent.json"))
    };
    let first = save().await;
    assert_eq!(before, first.0);
    assert_eq!(save().await, first);
}

pub(crate) struct ListedWindow {
    session: String,
    created: Option<u64>,
    provider: String,
    model: String,
    window: u64,
}

impl ListedWindow {
    pub(crate) fn apply(self, header: &mut Map<String, Value>) {
        let Some(model) = header.get("contextModel").or_else(|| header.get("model")) else { return };
        if header.contains_key("contextWindow")
            || header.get("time").and_then(|t| t["created"].as_u64()) != self.created
            || model["providerID"] != self.provider || model["id"] != self.model
        {
            return;
        }
        header.insert("contextWindow".into(), self.window.into());
        if let Some(context) = header.get_mut("context").and_then(Value::as_object_mut) {
            context.entry("window").or_insert(self.window.into());
        }
    }
}

/// What a client may change on a saved conversation's header.
#[derive(Debug, Default)]
pub struct SessionPatch {
    pub title: Option<String>,
    pub permissions: Option<Value>,
    pub metadata: Option<Map<String, Value>>,
}

/// What reading a conversation did (`SessionStore::view`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Viewed {
    /// It isn't here.
    Gone,
    /// Nothing new: it was read that far already.
    Unchanged,
    /// Read up to the turn that ended at `idle` (ms).
    Read { idle: u64 },
}

/// A new conversation, as the bridge makes one.
#[derive(Debug)]
pub struct NewSession {
    pub id: String,
    pub directory: String,
    pub agent: Option<String>,
    pub model: Value,
    pub title: Option<String>,
    pub permissions: Option<Value>,
    pub metadata: Map<String, Value>,
}

/// A replacement for the header's metadata that keeps the bridge's own notes.
fn kept_notes(before: Option<&Value>, mut given: Map<String, Value>) -> Value {
    let agent = before.and_then(|notes| notes.get("kuvoAgent")).cloned();
    let messages = before
        .and_then(|notes| notes.get("kuvo"))
        .and_then(|kuvo| kuvo.get("messages"))
        .cloned();
    match agent {
        Some(agent) => {
            given.insert("kuvoAgent".into(), agent);
        }
        None => {
            given.shift_remove("kuvoAgent");
        }
    }
    if let Some(messages) = messages {
        // Replaced in place, so the key keeps the position the client gave it.
        let kuvo = given
            .entry("kuvo")
            .or_insert_with(|| Value::Object(Map::new()));
        if !kuvo.is_object() {
            *kuvo = Value::Object(Map::new());
        }
        if let Some(kuvo) = kuvo.as_object_mut() {
            kuvo.insert("messages".into(), messages);
        }
    }
    Value::Object(given)
}

/// The other coding agents' native conversations keep the directory they began in.
pub fn can_move_project(header: &Map<String, Value>) -> bool {
    let opencode = |model: &Value| {
        model["providerID"].as_str()
            .and_then(crate::accounts::Provider::of_model)
            .is_some_and(|provider| provider.kind == crate::accounts::AgentKind::OpenCode)
    };
    header.get("model").is_some_and(opencode)
        && header.get("contextModel").is_none_or(|model| model.is_null() || opencode(model))
}

impl SessionStore {
    pub(crate) fn selection_changed(&self, id: &str) {
        if self.selections.receiver_count() != 0 {
            let _ = self.selections.send(id.to_owned());
        }
    }

    /// Refile an idle conversation in place. As in a move between computers, the
    /// stored transcript stays; native threads and file snapshots of the former
    /// folder cannot be taken up at the new one. The next turn hands over history
    /// to the fresh native session in the new directory.
    pub async fn move_project(&self, id: &str, directory: String, folders: Vec<String>)
        -> io::Result<Option<Map<String, Value>>>
    {
        self.place_project(id,directory,folders,None).await
    }

    /// A held arrival can move to a freshly recovered folder. Match its old
    /// directory under the session lock before discarding any native state.
    pub async fn place_project(&self,id:&str,directory:String,folders:Vec<String>,arrival:Option<String>)
        -> io::Result<Option<Map<String,Value>>>
    {
        let id = id.to_owned();
        let session = id.to_owned();
        let place = self.undo_place(&id);
        self.mutate_existing_with(&id, move |folder| {
            let mut header = read_header(folder, &session)?.ok_or(ErrorKind::NotFound)?.into_fields();
            if arrival.is_none() && !can_move_project(&header) {
                return Err(io::Error::new(ErrorKind::Unsupported,
                    "Moving a chat into a project isn't available in sessions with this agent."));
            }
            let current = header.get("location").and_then(|location| location["directory"].as_str());
            let chat = header.get("metadata").and_then(|metadata| metadata.pointer("/kuvo/chat")).and_then(Value::as_str);
            if current == Some(&directory) && chat != current {
                return Ok(header);
            }
            if arrival.as_deref().is_some_and(|from|current!=Some(from)){
                return Err(io::Error::other("The session has changed folders."));
            }
            let elsewhere = current != Some(&directory);
            let original = header.clone();
            place.ready(folder)?;
            let previous = super::read_agent(folder)?;
            let mut agent = previous.clone();
            let threads = super::slots(folder, &super::SessionHeader {
                id: session.clone(), fields: std::sync::Arc::new(header.clone()), listed_model: None,
            }, &mut agent)?;
            threads.clear();
            if let Some(entries) = agent.get_mut("kuvoInstructions").and_then(Value::as_object_mut) {
                entries.remove("kuvo.project-folders");
            }
            // The new instructions belong to the committed destination header, not
            // this preliminary native-state write. If interrupted between writes,
            // the next turn can safely hand over in the old directory instead.
            let agent_path = folder.join("agent.json");
            super::carry::place_header(&mut header, std::path::Path::new(&directory), false);
            // A chat can become a project in its own folder. Its files and
            // Undo history still belong here, before and after the change.
            if !elsewhere && let Some(staged) = original.get("revert") {
                header.insert("revert".into(), staged.clone());
            }
            if let Some(notes) = header.get_mut("metadata").and_then(|metadata| metadata.get_mut("kuvo")).and_then(Value::as_object_mut) {
                notes.remove("filed");
            }
            if !folders.is_empty() {
                let note = header.entry("metadata").or_insert_with(|| serde_json::json!({}));
                let kuvo = note.as_object_mut().ok_or(ErrorKind::InvalidData)?
                    .entry("kuvo").or_insert_with(|| serde_json::json!({}));
                let kuvo = kuvo.as_object_mut().ok_or(ErrorKind::InvalidData)?;
                kuvo.insert("projectFoldersInstruction".into(), serde_json::json!({
                    "directory": directory, "folders": folders
                }));
            }
            if !folders.is_empty() {
                let permissions = header.entry("permissions").or_insert_with(|| serde_json::json!([]));
                if let Some(rules) = permissions.as_array_mut() {
                    // Project folders override the normal outside-folder ask, not
                    // the session's explicit rules or inherited restrictions.
                    let place = rules.iter().rposition(|rule| rule["action"] == "external_directory"
                        && rule["resource"] == "*" && rule["effect"] == "ask").map_or(0, |at| at + 1);
                    let paths = folders.iter().flat_map(|folder| {
                        let path = std::path::PathBuf::from(folder);
                        let real = path.canonicalize().ok();
                        std::iter::once(path).chain(real)
                    }).collect::<std::collections::BTreeSet<_>>();
                    let adding = paths.into_iter().map(|path| serde_json::json!(path.join("*")))
                        .filter(|resource| !rules.iter().any(|rule| rule["action"] == "external_directory" && rule["resource"] == *resource))
                        .map(|resource| serde_json::json!({"action":"external_directory","resource":resource,"effect":"allow"}))
                        .collect::<Vec<_>>();
                    rules.splice(place..place, adding);
                }
            }
            // (Undo's notes are of the files where it was: they go once it's in the new place, also if
            // Kuvo stops in between.)
            if elsewhere {
                // A rolled-back reader can redo a staged Undo from revertFiles
                // and the cut's before tree. It also treats a top-level
                // revertTo without a staged header as an interrupted Undo
                // and would restore those paths in the destination.
                if let Some(to) = agent.shift_remove("revertTo") {
                    agent.insert(super::undo_rows::MOVING_REDO.into(), serde_json::json!({"revertTo":to}));
                }
                agent.insert(super::undo_rows::MOVING.into(), directory.into());
            }
            let moved = files::write_atomic(&agent_path, &serde_json::to_vec(&agent)?).and_then(|()| {
                #[cfg(test)]
                super::undo_rows::tests::meanwhile(folder, "before its new place is saved");
                #[cfg(debug_assertions)]
                kuvo_store::test_stop::at("project-before-header");
                files::write_atomic(&folder.join("session.json"), &serde_json::to_vec(&FORMAT.encode(header.clone()))?)
            });
            if let Err(error) = moved {
                // Best effort rollback on an ordinary failed write; after
                // a power cut the cleared native state is still safe in the old folder.
                // Atomic writes can report a directory-sync failure *after*
                // the rename. Never restore old native state over a possibly
                // published new location.
                if read_header(folder, &session).is_ok_and(|saved|
                    saved.is_some_and(|saved| saved.into_fields() == original))
                    && super::read_agent(folder).is_ok_and(|saved| saved != previous)
                    && let Err(rollback) = files::write_atomic(&agent_path, &serde_json::to_vec(&previous)?)
                {
                    eprintln!("Couldn't restore the session's native state after a failed move: {rollback}");
                }
                return Err(error);
            }
            #[cfg(test)]
            super::undo_rows::tests::meanwhile(folder, "before its notes go");
            #[cfg(debug_assertions)]
            kuvo_store::test_stop::at("project-after-header");
            if let Err(error) = place.end_move(folder) {
                eprintln!("Couldn't remove a moved session's older Undo notes: {error}. They go as it's next changed.");
            }
            Ok(header)
        }).await
    }

    pub fn make_id(prefix: &str) -> io::Result<String> {
        // Session ID creation fails on a pre-epoch clock; the shared views clamp to zero.
        let millis = SystemTime::UNIX_EPOCH
            .elapsed()
            .map_err(io::Error::other)?
            .as_millis();
        let mut random = [0; 9];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        Ok(format!("{prefix}_{millis:012x}{}", hex::encode(random)))
    }

    pub async fn create(&self, header: Map<String, Value>) -> io::Result<()> {
        let id = header
            .get("id")
            .and_then(Value::as_str)
            .ok_or(ErrorKind::InvalidInput)?;
        let folder = self.folder(id).ok_or(ErrorKind::InvalidInput)?;
        let id = id.to_owned();
        let made = tokio::task::spawn_blocking(move || {
            files::write_new(
                &folder.join("session.json"),
                &serde_json::to_vec(&FORMAT.encode(header))?,
            )
        })
        .await?;
        // (Listed again at once, not only once the folder's watch tells of it.)
        self.listed.written(&id);
        made
    }

    /// Save a new conversation's header. Answers it as saved.
    pub async fn begin(&self, new: NewSession) -> io::Result<Map<String, Value>> {
        self.begin_with_greeting(new, false).await
    }

    /// The guide's own conversation exists before any model or turn is needed.
    pub async fn begin_primary(&self, new: NewSession) -> io::Result<Map<String, Value>> {
        self.begin_with_greeting(new, true).await
    }

    async fn begin_with_greeting(&self, new: NewSession, greeting: bool) -> io::Result<Map<String, Value>> {
        use sha1::{Digest, Sha1};
        let waiting = new.metadata.get("kuvo").is_some_and(|kuvo| kuvo["waitsForModel"] == true);
        let kind = if (greeting || waiting) && new.model.is_null() {
            None
        } else {
            Some(new.model["providerID"].as_str()
                .and_then(crate::accounts::Provider::model_kind)
                .ok_or(ErrorKind::InvalidInput)?)
        };
        let now = crate::turn_projection::now();
        let project = hex::encode(Sha1::digest(new.directory.as_bytes()));
        let mut header = Map::new();
        header.insert("id".into(), new.id.into());
        header.insert("projectID".into(), format!("prj_{}", &project[..16]).into());
        header.insert(
            "agent".into(),
            new.agent
                .filter(|agent| !agent.is_empty() && agent != "plan")
                .unwrap_or_else(|| "build".into())
                .into(),
        );
        header.insert("model".into(), new.model);
        header.insert("cost".into(), 0.into());
        header.insert(
            "tokens".into(),
            serde_json::json!({"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}),
        );
        let mut time = serde_json::json!({ "created": now, "updated": now });
        if greeting {
            time["idle"] = now.into();
        }
        header.insert("time".into(), time);
        if let Some(title) = new.title {
            header.insert("title".into(), title.into());
        }
        header.insert(
            "location".into(),
            serde_json::json!({ "directory": new.directory }),
        );
        if let Some(permissions) = new.permissions {
            header.insert("permissions".into(), permissions);
        }
        let mut metadata = new.metadata;
        if let Some(kind) = kind {
            metadata.insert("kuvoAgent".into(), kind.into());
        }
        header.insert("metadata".into(), Value::Object(metadata));
        self.create(header.clone()).await?;
        Ok(header)
    }

    /// The conversation's mode from its next message. `None` when it isn't here; otherwise the
    /// mode it was in, when it changed.
    pub async fn select_agent(&self, id: &str, agent: &str) -> io::Result<Option<Option<Value>>> {
        let mode = if agent.is_empty() || agent == "plan" { "build" } else { agent }.to_owned();
        let Some(header) = self.read(id).await? else {
            return Ok(None);
        };
        let previous = header.into_fields().get("agent").cloned();
        if previous.as_ref().and_then(Value::as_str) == Some(mode.as_str()) {
            return Ok(Some(None));
        }
        let chosen = mode.clone();
        if !self
            .change_header(id, move |header| {
                header.insert("agent".into(), Value::String(chosen));
            })
            .await?
        {
            return Ok(None);
        }
        let mut row = serde_json::json!({
            "type":"agent-switched", "id":Self::make_id("msg")?,
            "time":{"created":crate::turn_projection::now()}, "agent":mode,
        });
        if let Some(previous) = &previous {
            row["previous"] = previous.clone();
        }
        if !self.write_messages(id, vec![row]).await? {
            return Ok(None);
        }
        Ok(Some(Some(previous.unwrap_or(Value::Null))))
    }

    /// Puts the conversation on `model` from its next turn, as the bridge does: a model of
    /// another maker's measures its context anew, and the conversation says it switched. A
    /// subagent's model is its agent's to pick, and one whose agent isn't `connected` isn't
    /// picked. `said`: a line the conversation shows of who switched it, where it wasn't its person.
    /// `None` when it isn't here; otherwise the model it was on, when it changed.
    pub async fn select_model(
        &self,
        id: &str,
        model: Value,
        said: Option<String>,
        connected: bool,
    ) -> io::Result<Option<Option<Value>>> {
        let invalid = |words: &str| io::Error::new(ErrorKind::InvalidInput, words.to_owned());
        let named = |field: &str| model[field].as_str().is_some_and(|value| !value.is_empty());
        if !named("providerID") || !named("id") {
            return Err(invalid("That isn't a model."));
        }
        let Some(header) = self.read(id).await? else {
            return Ok(None);
        };
        let header = header.into_fields();
        let previous = header.get("model").cloned();
        let same = |one: &Value, other: &Value| {
            one["providerID"] == other["providerID"] && one["id"] == other["id"]
        };
        let identical = move |previous: Option<&Value>, model: &Value| previous.is_some_and(|previous| {
            same(previous, model) && previous["variant"] == model["variant"]
        });
        if header
            .get("parentID")
            .is_some_and(|parent| !parent.is_null())
            && previous.is_some()
            && !identical(previous.as_ref(), &model)
        {
            return Err(invalid("A subagent's model is its agent's to pick."));
        }
        if !connected {
            return Err(invalid("That model's agent isn't connected."));
        }
        let kind = model["providerID"]
            .as_str()
            .and_then(crate::accounts::Provider::model_kind);
        // COMPAT(2027-03-11): Move the legacy native state into its own slot while the header still
        // identifies its original model.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        self.mutate_existing(id, |folder| {
            let Some(header) = super::read_header(
                folder,
                folder
                    .file_name()
                    .and_then(|id| id.to_str())
                    .ok_or(ErrorKind::InvalidInput)?,
            )?
            else {
                return Ok(());
            };
            let mut agent = super::read_agent(folder)?;
            if !agent.contains_key("threads")
                && !super::legacy_state(&agent).is_empty()
            {
                super::slots(folder, &header, &mut agent)?;
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            Ok(())
        })
        .await?;
        // Whether it changes is looked at as it's written: another pick may be on its way there.
        let (session, chosen) = (id.to_owned(), model.clone());
        let changed = self
            .mutate_existing_with(id, move |folder| {
                let mut header = read_header(folder, &session)?.ok_or(ErrorKind::NotFound)?.into_fields();
                let before = header.get("model").cloned();
                if identical(before.as_ref(), &chosen) {
                    return Ok(None);
                }
                if !before.as_ref().is_some_and(|before| same(before, &chosen)) {
                    header.remove("context");
                    header.remove("contextWindow");
                    header.remove("contextModel");
                }
                header.insert("model".into(), chosen);
                if let Some(kind) = kind {
                    let metadata = header
                        .entry("metadata")
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(metadata) = metadata.as_object_mut() {
                        metadata.insert("kuvoAgent".into(), kind.into());
                    }
                }
                files::write_atomic(&folder.join("session.json"), &serde_json::to_vec(&FORMAT.encode(header))?)?;
                Ok(Some(before))
            })
            .await?;
        let previous = match changed {
            None => return Ok(None),
            Some(None) => return Ok(Some(None)),
            Some(Some(previous)) => previous,
        };
        let mut row = serde_json::json!({
            "type": "model-switched", "id": Self::make_id("msg")?,
            "time": {"created": crate::turn_projection::now()}, "model": model,
        });
        if let Some(previous) = &previous {
            row["previous"] = previous.clone();
        }
        let mut rows = vec![row];
        if let Some(said) = said {
            rows.push(serde_json::json!({
                "type": "system", "id": Self::make_id("msg")?,
                "time": {"created": crate::turn_projection::now()}, "text": said,
            }));
        }
        let notice = self.write_messages(id, rows).await;
        // The model is already saved even if the notice couldn't be.
        self.selection_changed(id);
        notice?;
        Ok(Some(Some(previous.unwrap_or(Value::Null))))
    }

    pub(crate) async fn change_header(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Map<String, Value>) + Send + 'static,
    ) -> io::Result<bool> {
        self.change_header_only(id, false, edit).await
    }

    async fn change_header_only(
        &self,
        id: &str,
        archive: bool,
        edit: impl FnOnce(&mut Map<String, Value>) + Send + 'static,
    ) -> io::Result<bool> {
        Ok(self.mutate_existing_with_access(id, archive, move |folder, header| {
            let mut header = header.into_fields();
            edit(&mut header);
            files::write_atomic_confirmed(
                &folder.join("session.json"),
                &serde_json::to_vec(&FORMAT.encode(header))?,
            )
        })
        .await?.is_some())
    }

    /// Save just the conversation's own summary limit, preserving all other fields.
    pub async fn set_summary_limit(&self, id: &str, value: Option<crate::session_view::Compaction>) -> io::Result<bool> {
        self.change_header(id, move |header| {
            let key = crate::session_view::OVERRIDE;
            if let Some(value) = value { header.insert(key.into(), value.id().into()); }
            else { header.remove(key); }
        }).await
    }

    /// Read again from the agent's catalog if this hint expires or the computer restarts.
    pub fn remember_listed_window(&self, id: &str, header: &Map<String, Value>, window: u64) {
        let Some(model) = header.get("contextModel").or_else(|| header.get("model")) else { return };
        let (Some(provider), Some(model)) = (model["providerID"].as_str(), model["id"].as_str()) else { return };
        let mut hints = self.listed_windows.lock().unwrap_or_else(|e| e.into_inner());
        hints.retain(|hint| hint.session != id);
        if window == 0 { return; }
        hints.push_front(ListedWindow {
            session: id.into(), provider: provider.into(), model: model.into(), window,
            created: header.get("time").and_then(|t| t["created"].as_u64()),
        });
        hints.truncate(64);
    }

    pub(crate) fn take_listed_window(&self, id: &str) -> Option<ListedWindow> {
        let mut hints = self.listed_windows.lock().unwrap_or_else(|e| e.into_inner());
        let index = hints.iter().position(|hint| hint.session == id)?;
        hints.remove(index)
    }

    /// Apply a client's change to a saved conversation, as the bridge does: its
    /// own notes (whose agent it is, how a subagent is written to) survive a
    /// metadata replacement. `None` when the conversation isn't here.
    pub async fn update(
        &self,
        id: &str,
        patch: SessionPatch,
    ) -> io::Result<Option<Map<String, Value>>> {
        // Archive and unarchive only change session.json. The edit journal
        // owns messages, agent state and the queue. Leave it intact.
        let archive = patch.title.is_none() && patch.permissions.is_none()
            && patch.metadata.as_ref().is_some_and(|m| m.contains_key("kuvo.archived"));
        let now = crate::turn_projection::now();
        let (send, updated) = std::sync::mpsc::channel();
        let changed = self
            .change_header_only(id, archive, move |header| {
                let SessionPatch {
                    title,
                    permissions,
                    metadata,
                } = patch;
                if let Some(title) = title {
                    super::titles::set_title(header, title);
                }
                if let Some(permissions) = permissions {
                    header.insert("permissions".into(), permissions);
                }
                if let Some(given) = metadata {
                    header.insert("metadata".into(), kept_notes(header.get("metadata"), given));
                }
                let time = header
                    .entry("time")
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(time) = time.as_object_mut() {
                    time.insert("updated".into(), now.into());
                }
                let _ = send.send(header.clone());
            })
            .await?;
        if changed {
            self.selection_changed(id);
        }
        Ok(changed.then(|| updated.try_recv().ok()).flatten())
    }

    /// Read on every client up to `idle` (ms; none: where its last turn ended): `time.viewed`,
    /// which never goes back.
    pub async fn view(&self, id: &str, idle: Option<u64>) -> io::Result<Viewed> {
        let Some(header) = self.read(id).await? else {
            return Ok(Viewed::Gone);
        };
        let time = header.fields.get("time");
        let at = |key: &str| time.and_then(|time| time.get(key)).and_then(Value::as_u64);
        let viewed = at("viewed").unwrap_or(0);
        let Some(idle) = idle.or_else(|| at("idle").max(at("replied"))).filter(|idle| *idle > viewed) else {
            return Ok(Viewed::Unchanged);
        };
        let changed = self
            .change_header(id, move |header| {
                let time = header.entry("time").or_insert_with(|| Value::Object(Map::new()));
                if let Some(time) = time.as_object_mut() {
                    let viewed = time.get("viewed").and_then(Value::as_u64).unwrap_or(0);
                    time.insert("viewed".into(), viewed.max(idle).into());
                }
            })
            .await?;
        Ok(if changed { Viewed::Read { idle } } else { Viewed::Gone })
    }

    /// Read the start of a long turn without paging back through its steps.
    pub async fn message_created(&self, id: &str, message: &str) -> io::Result<Option<u64>> {
        let Some(folder) = self.folder(id) else { return Ok(None) };
        let message = message.to_owned();
        tokio::task::spawn_blocking(move || {
            Ok(super::read_row(&folder, &message)?.and_then(|row| row["time"]["created"].as_u64()))
        }).await?
    }

    pub async fn has_message(&self, id: &str, message: &str) -> io::Result<bool> {
        self.prepare(id).await;
        let Some(folder) = self.folder(id) else {
            return Ok(false);
        };
        let message = message.to_owned();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            if read_header(&folder, &id)?.is_none() {
                return Ok(false);
            }
            let transcript = folder.join(TRANSCRIPT);
            if transcript.try_exists()? {
                let db = sqlite::open_agent_index(&transcript, Duration::from_secs(1))
                    .map_err(io::Error::other)?;
                if super::aliases::ready(&db).map_err(io::Error::other)? {
                    // A steered row still waiting for its agent isn't delivered yet; its routine
                    // aliases still count, as they did in the old body scan.
                    return db
                        .query_row(
                            "SELECT CASE WHEN EXISTS(SELECT 1 FROM message WHERE id = ?1 AND COALESCE(json_extract(body, '$.metadata.kuvo.steerPending'), 0) <> 1) THEN 1 ELSE EXISTS(
                                SELECT 1 FROM message_alias WHERE alias = ?1) END",
                            [&message],
                            |row| row.get(0),
                        )
                        .map_err(io::Error::other);
                }
                // The original index could miss shared aliases. Until the replacement
                // is complete, use the bodies, just as for an unindexed transcript.
                return db
                    .query_row(
                        "SELECT CASE WHEN EXISTS(SELECT 1 FROM message WHERE id = ?1 AND COALESCE(json_extract(body, '$.metadata.kuvo.steerPending'), 0) <> 1) THEN 1 ELSE EXISTS(
                            SELECT 1 FROM message, json_each(CASE WHEN json_valid(message.body) THEN message.body END,
                                '$.metadata.kuvo.routineAliases') alias
                            WHERE alias.type = 'text' AND alias.value = ?1) END",
                        [&message],
                        |row| row.get(0),
                    )
                    .map_err(io::Error::other);
            }
            let Some(raw) = files::read(&folder.join("messages.json"))? else {
                return Ok(false);
            };
            let rows: Vec<Value> = serde_json::from_slice(&raw)?;
            Ok(rows.iter().any(|row| (row["id"] == message
                && row.pointer("/metadata/kuvo/steerPending").and_then(Value::as_bool) != Some(true))
                || row.pointer("/metadata/kuvo/routineAliases")
                    .and_then(Value::as_array).is_some_and(|aliases| aliases.iter().any(|alias| alias == &message))))
        })
        .await?
    }

    /// Kuvo's mark `key` on row `row` of `id`'s conversation (`metadata.kuvo.<key>`). The
    /// conversation's folder (none where it has none) once marked; `None` where there's no such
    /// row.
    pub async fn mark_row(
        &self,
        id: &str,
        row: &str,
        key: &str,
        mark: Value,
    ) -> io::Result<Option<Option<String>>> {
        self.prepare(id).await;
        let (session, row, key) = (id.to_owned(), row.to_owned(), key.to_owned());
        let marked = self
            .mutate_existing_with(id, move |folder| {
                let Some(mut body) = super::read_row(folder, &row)? else {
                    return Ok(None);
                };
                let Some(fields) = body.as_object_mut() else {
                    return Err(io::Error::new(ErrorKind::InvalidData, "The row isn't an object."));
                };
                // (Metadata it can't read as it is stays as it is: never written over.)
                let unreadable = || io::Error::new(ErrorKind::InvalidData, "The row's metadata isn't an object.");
                let metadata = fields
                    .entry("metadata")
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .ok_or_else(unreadable)?;
                let kuvo = metadata
                    .entry("kuvo")
                    .or_insert_with(|| Value::Object(Map::new()))
                    .as_object_mut()
                    .ok_or_else(unreadable)?;
                if super::STEP_MARKS.contains(&key.as_str()) {
                    let starts = kuvo
                        .entry(key)
                        .or_insert_with(|| Value::Object(Map::new()))
                        .as_object_mut()
                        .ok_or_else(unreadable)?;
                    if let Value::Object(mark) = mark {
                        starts.extend(mark);
                    }
                } else {
                    kuvo.insert(key, mark);
                }
                super::write_messages(folder, vec![body])?;
                Ok(Some(
                    read_header(folder, &session)?
                        .and_then(|header| header.directory().map(str::to_owned)),
                ))
            })
            .await?;
        Ok(marked.flatten())
    }

    /// Whether a step of `id`'s conversation names `child`'s session, as a
    /// fork's copied steps do.
    pub(crate) async fn shows_subagent(&self, id: &str, child: &str) -> io::Result<bool> {
        let Some(folder) = self.folder(id) else {
            return Ok(false);
        };
        let child = child.to_owned();
        tokio::task::spawn_blocking(move || {
            let names = |body: &Value| {
                body["type"] == "assistant"
                    && body["content"].as_array().is_some_and(|content| {
                        content.iter().any(|part| {
                            part["type"] == "tool"
                                && part["state"]["metadata"]["sessionID"] == child.as_str()
                        })
                    })
            };
            let transcript = folder.join(TRANSCRIPT);
            if transcript.try_exists()? {
                let db = sqlite::open_agent_index(&transcript, Duration::from_secs(1))
                    .map_err(io::Error::other)?;
                let mut statement = db
                    .prepare("SELECT body FROM message WHERE instr(body, ?1) > 0")
                    .map_err(io::Error::other)?;
                let rows = statement
                    .query_map([&child], |row| row.get::<_, String>(0))
                    .map_err(io::Error::other)?;
                for body in rows {
                    if names(&serde_json::from_str(&body.map_err(io::Error::other)?)?) {
                        return Ok(true);
                    }
                }
                return Ok(false);
            }
            let Some(raw) = files::read(&folder.join("messages.json"))? else {
                return Ok(false);
            };
            let rows: Vec<Value> = serde_json::from_slice(&raw)?;
            Ok(rows.iter().any(names))
        })
        .await?
    }

    /// The rows of a turn (their IDs begin with `prefix`) that a message stands right after: the
    /// agent read it once that step was over.
    pub(crate) async fn read_after(&self, id: &str, prefix: String) -> io::Result<std::collections::BTreeSet<String>> {
        self.prepare(id).await;
        let folder = self.folder(id).ok_or(ErrorKind::InvalidInput)?;
        tokio::task::spawn_blocking(move || {
            let file = folder.join(TRANSCRIPT);
            if !file.try_exists()? {
                return Ok(std::collections::BTreeSet::new());
            }
            let db = sqlite::open_agent_index(&file, Duration::from_secs(1))
                .map_err(io::Error::other)?;
            let mut statement = db.prepare(
                "SELECT step.id FROM message AS step
                 JOIN message AS next ON next.position = (SELECT MIN(position) FROM message WHERE position > step.position)
                 WHERE substr(step.id, 1, length(?1)) = ?1 AND substr(next.id, 1, length(?1)) <> ?1
                   AND json_extract(next.body, '$.type') IN ('user', 'synthetic')",
            ).map_err(io::Error::other)?;
            let rows = statement
                .query_map([prefix], |row| row.get::<_, String>(0))
                .map_err(io::Error::other)?;
            rows.collect::<Result<_, _>>().map_err(io::Error::other)
        })
        .await?
    }

    pub(crate) async fn turn_messages(&self, id: &str, prefix: String) -> io::Result<Vec<Value>> {
        self.prepare(id).await;
        let folder = self.folder(id).ok_or(ErrorKind::InvalidInput)?;
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            if read_header(&folder, &id)?.is_none() {
                return Err(ErrorKind::NotFound.into());
            }
            let file = folder.join(TRANSCRIPT);
            if !file.try_exists()? {
                return Ok(Vec::new());
            }
            let db = sqlite::open_agent_index(&file, Duration::from_secs(1))
                .map_err(io::Error::other)?;
            let mut statement = db.prepare(
                "SELECT body FROM message WHERE substr(id, 1, length(?1)) = ?1 ORDER BY position",
            ).map_err(io::Error::other)?;
            let rows = statement
                .query_map([prefix], |row| row.get::<_, String>(0))
                .map_err(io::Error::other)?;
            rows.map(|body| Ok(serde_json::from_str(&body.map_err(io::Error::other)?)?))
                .collect()
        })
        .await?
    }
}

#[cfg(test)]
#[tokio::test]
async fn child_sessions_survive_restart_without_growing_agent_json() {
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("agents/sessions");
    let store = SessionStore::new(root.clone());
    let id = "ses_children";
    let header = json!({"id":id,"time":{"created":1},"location":{"directory":temp.path()}});
    store.create(header.as_object().unwrap().clone()).await.unwrap();
    let file = root.join(id).join("agent.json");
    for (provider, key) in [("claude-code", "claudeSubagents"), ("codex-cli", "codexSubagents")] {
        let mut state = json!({"nativeID":"one", (key):{}});
        for n in 0..1000 {
            state[key][format!("child{n}")] = json!({"session": format!("ses_{n}")});
        }
        let save = |state: &Value| store.save_state(id, provider, state.as_object().unwrap().clone());
        save(&state).await.unwrap();
        let stamp = files::file_stamp(&file).unwrap();
        assert!(std::fs::metadata(&file).unwrap().len() < 1024);
        state[key]["next"] = json!({"session":"ses_next"});
        save(&state).await.unwrap();
        assert_eq!(files::file_stamp(&file).unwrap(), stamp);
        let mut packed = super::read_agent(&root.join(id)).unwrap();
        super::subagents::portable(&root.join(id), &mut packed).unwrap();
        assert_eq!(packed["threads"][provider]["state"], state);
        assert!(packed["threads"][provider].get(super::subagents::ROWS).is_none());
        let restarted = SessionStore::new(root.clone());
        assert_eq!(restarted.saved_state(id, provider).await.unwrap().unwrap(), *state.as_object().unwrap());
        state.as_object_mut().unwrap().remove(key);
        save(&state).await.unwrap();
        let db = super::open_transcript(&root.join(id).join(TRANSCRIPT)).unwrap();
        assert_eq!(db.query_row("SELECT count(*) FROM subagent", [], |row| row.get::<_, usize>(0)).unwrap(), 0);
        assert_eq!(restarted.saved_state(id, provider).await.unwrap().unwrap(), *state.as_object().unwrap());
    }
}

#[cfg(test)]
#[tokio::test]
async fn child_sessions_stay_inline_until_the_trial_is_confirmed() {
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("agents/sessions");
    let store = SessionStore::new(root.clone());
    let id = "ses_children";
    let header = json!({"id":id,"time":{"created":1},"location":{"directory":temp.path()}});
    store.create(header.as_object().unwrap().clone()).await.unwrap();
    // A beta conversation can already have a current transcript and Undo rows.
    store.undo_place(id).ready(&root.join(id)).unwrap();
    let trial = temp.path().join("run/previous");
    files::write_atomic(&trial, b"previous").unwrap();
    let state = json!({"nativeID":"one","codexSubagents":{"first":{"session":"ses_old"}}});
    let save = || store.save_state(id, "codex-cli", state.as_object().unwrap().clone());
    save().await.unwrap();
    let slot = || super::read_agent(&root.join(id)).unwrap()["threads"]["codex-cli"].clone();
    assert_eq!(slot()["state"], state);
    assert!(slot().get(super::subagents::ROWS).is_none());
    std::fs::remove_file(trial).unwrap();
    let read = || store.saved_state(id, "codex-cli");
    assert_eq!(read().await.unwrap().unwrap(), *state.as_object().unwrap());
    save().await.unwrap();
    assert!(slot()["state"].get("codexSubagents").is_none());
    assert_eq!(read().await.unwrap().unwrap(), *state.as_object().unwrap());
}
