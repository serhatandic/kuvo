//! Portable conversation lanes for a move. The move worker owns admission,
//! the peer journal and the activation decision. This service knows only
//! the local coding agents' records and their native conversation files.

use super::{FORMAT, SessionStore, arrays, TRANSCRIPT, read_agent, read_header, slots, valid_id};
use crate::{
    accounts::Provider,
    native_carry::{self, Inventory},
    resident::ResidentAgents,
    roster::{Agent, Roster},
    session_runs::SessionRuns,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use kuvo_store::{files, sqlite};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    io::{self, ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

/// The same inventory that selects a family decides which lines can
/// advance on their own. A subagent answers its parent instead.
pub struct MoveFamily {
    pub sessions: Vec<String>,
    pub owners: Vec<usize>,
    pub lines: BTreeSet<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FileProof {
    path: String,
    size: u64,
    sha256: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum How {
    Files,
    Handover,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Why {
    NotCarried,
    LeftOut,
    Missing,
    UnknownAgent,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Lane {
    provider: String,
    session: String,
    how: How,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    why: Option<Why>,
    items: Vec<String>,
    memory: bool,
    files: usize,
    bytes: u64,
    list: Vec<FileProof>,
}

/// The model's portable provider and native model identifier, without client-only settings.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ModelSelection {
    #[serde(rename = "providerID")]
    pub provider: String,
    pub id: String,
}

/// Give a carried conversation its new folder and project identity.
pub(super) fn place_header(header: &mut Map<String, Value>, directory: &Path, chat: bool) {
    // (A header from another computer may carry no location: it gets this one's.)
    let location = header.entry("location").or_insert_with(|| json!({}));
    if !location.is_object() {
        *location = json!({});
    }
    location["directory"] = json!(directory);
    if chat {
        header.entry("metadata").or_insert_with(|| json!({}))["kuvo"]["chat"] =
            json!(directory);
    } else if let Some(kuvo) = header
        .get_mut("metadata")
        .and_then(|metadata| metadata.get_mut("kuvo"))
        .and_then(Value::as_object_mut)
    {
        kuvo.remove("chat");
    }
    header.insert(
        "projectID".into(),
        format!(
            "prj_{}",
            &hex::encode(Sha1::digest(directory.to_string_lossy().as_bytes()))[..16]
        )
        .into(),
    );
    header.remove("revert");
    // This computer's project folders are not another computer's.
    if let Some(notes) = header.get_mut("metadata").and_then(|note| note.get_mut("kuvo"))
        .and_then(Value::as_object_mut)
    {
        notes.remove("projectFoldersInstruction");
    }
}

fn selected_model(fields: &Map<String, Value>) -> Option<ModelSelection> {
    serde_json::from_value(fields.get("model")?.clone()).ok()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct CarriedSession {
    id: String,
    #[serde(rename = "parentID", default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<ModelSelection>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Manifest {
    root: String,
    sessions: Vec<CarriedSession>,
    lanes: Vec<Lane>,
    records: Vec<FileProof>,
    digest: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LeftOf {
    provider: String,
    paths: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory: Option<PathBuf>,
    directory: String,
}

/// Only the exact slot can take this conversation.
pub enum DestinationAccount {
    Ready,
    NotInstalled {
        agent: &'static str,
    },
    SignedOut {
        agent: &'static str,
    },
    NeedsModelSignIn,
}

pub struct Packed {
    pub sessions: Vec<String>,
    pub digest: String,
    pub left: Vec<LeftOf>,
}

pub struct Placement {
    pub sessions: Vec<String>,
    pub digest: String,
    pub came: Option<ModelSelection>,
    pub model: Option<ModelSelection>,
}

#[derive(Clone)]
pub struct Carrying {
    store: SessionStore,
    agents: ResidentAgents,
    runs: SessionRuns,
    /// Placement and its undo must not run over one another.
    placement: Arc<Mutex<()>>,
}

impl Carrying {
    pub fn new(store: SessionStore, agents: ResidentAgents, runs: SessionRuns) -> Self {
        Self {
            store,
            agents,
            runs,
            placement: Arc::default(),
        }
    }

    pub fn runs(&self) -> &SessionRuns {
        &self.runs
    }

    /// A conversation and everything that goes with it: its subagents' sessions, and its side
    /// chats (`kuvo.sideOf`, in the order they were started) with theirs.
    pub async fn family(&self, root: &str) -> io::Result<Vec<String>> {
        self.families(&[root.to_owned()]).await
    }

    /// A single inventory read for the selected roots and all their descendants.
    pub async fn families(&self, roots: &[String]) -> io::Result<Vec<String>> {
        Ok(self.families_with_roots(roots).await?.sessions)
    }

    /// For each session in the inventory, which selected root brought it along.
    pub async fn families_with_roots(&self, roots: &[String]) -> io::Result<MoveFamily> {
        let all = self.store.headers().await?;
        if roots.is_empty() || roots.iter().any(|root| !all.iter().any(|header| header.id() == root)) {
            return Err(ErrorKind::NotFound.into());
        }
        let mut family = vec![];
        let mut owners = Vec::new();
        let mut lines: BTreeSet<_> = roots.iter().cloned().collect();
        let mut pending: VecDeque<_> = roots.iter().cloned().enumerate().collect();
        let mut known = BTreeSet::new();
        while let Some((root, id)) = pending.pop_front() {
            if !known.insert(id.clone()) {
                return Err(invalid("Its conversations aren't its own."));
            }
            for child in all
                .iter()
                .filter(|header| header.parent() == Some(id.as_str()))
            {
                pending.push_back((root, child.id().to_owned()));
            }
            let mut sides = all
                .iter()
                .filter(|header| header.parent().is_none() && header.side_of() == Some(id.as_str()))
                .collect::<Vec<_>>();
            sides.sort_by(|one, other| one.created().cmp(&other.created()).then_with(|| one.id().cmp(other.id())));
            lines.extend(sides.iter().map(|side| side.id().to_owned()));
            pending.extend(sides.into_iter().map(|side| (root, side.id().to_owned())));
            family.push(id);
            owners.push(root);
        }
        Ok(MoveFamily { sessions: family, owners, lines })
    }

    /// The side chats kept beside `root` (`kuvo.sideOf`), in the order they were started.
    pub async fn sides(&self, root: &str) -> io::Result<Vec<String>> {
        let all = self.store.headers().await?;
        let mut sides = all
            .iter()
            .filter(|header| header.parent().is_none() && header.side_of() == Some(root))
            .collect::<Vec<_>>();
        sides.sort_by(|one, other| one.created().cmp(&other.created()).then_with(|| one.id().cmp(other.id())));
        Ok(sides.into_iter().map(|side| side.id().to_owned()).collect())
    }

    pub async fn destination_account(&self, provider: &str) -> DestinationAccount {
        let Some(provider) = Provider::of_model(provider) else {
            return DestinationAccount::NeedsModelSignIn;
        };
        let roster = self.agents.roster();
        let agent = provider.kind.display_name();
        let status = match roster.find(&provider) {
            Some(entry) => entry.status(false).await.ok(),
            None => None,
        };
        if status.as_ref().is_some_and(|s| s.installed && s.signed_in && !s.ended && !s.unchecked) {
            DestinationAccount::Ready
        } else if provider.kind == crate::accounts::AgentKind::OpenCode {
            DestinationAccount::NeedsModelSignIn
        } else if status.is_some_and(|s| !s.installed) {
            DestinationAccount::NotInstalled { agent }
        } else {
            DestinationAccount::SignedOut { agent }
        }
    }

    async fn settle(&self, family: &[String]) -> io::Result<()> {
        let busy = || {
            let running = self.runs.running();
            let work = self.store.background().work(true);
            family
                .iter()
                .any(|id| running.contains(id) || work.contains_key(id))
        };
        if busy() {
            return Err(io::Error::new(ErrorKind::WouldBlock, "It's working."));
        }
        let roster = self.agents.roster();
        for id in family {
            for entry in roster.all() {
                entry.agent.close_thread(id).await?;
            }
        }
        if busy() {
            return Err(io::Error::new(ErrorKind::WouldBlock, "It's working."));
        }
        Ok(())
    }

    async fn stamp_origin(&self, family: &[String], origin: &str) -> io::Result<()> {
        if origin.is_empty() {
            return Ok(());
        }
        for id in family {
            let mut after = None;
            loop {
                let page = self
                    .store
                    .message_page(id, after, 128, super::MessageOrder::OldestFirst)
                    .await?
                    .ok_or(ErrorKind::NotFound)?;
                let next = page
                    .messages
                    .last()
                    .and_then(|row| row["id"].as_str())
                    .map(str::to_owned);
                let mut stamped = Vec::new();
                for mut row in page.messages {
                    if matches!(row["type"].as_str(), Some("user" | "assistant"))
                        && row["time"]["origin"].is_null()
                    {
                        row["time"]["origin"] = json!(origin);
                        stamped.push(row);
                    }
                }
                if !stamped.is_empty() {
                    self.store.write_rows(id, stamped).await?;
                }
                if !page.more || next.is_none() {
                    break;
                }
                after = next;
            }
        }
        Ok(())
    }

    /// A pack's manifest and the files it names. `into` belongs to the
    /// move worker's staging directory; nothing is written into the project.
    pub async fn pack(
        &self,
        root: &str,
        into: &Path,
        conversation: bool,
        most: u64,
        origin: Option<&str>,
    ) -> io::Result<Packed> {
        self.pack_roots(&[root.to_owned()], into, conversation, most, origin).await
    }

    pub async fn pack_roots(
        &self, roots: &[String], into: &Path, conversation: bool, most: u64, origin: Option<&str>,
    ) -> io::Result<Packed> {
        let family = self.families(roots).await?;
        let root = &roots[0];
        self.settle(&family).await?;
        for id in &family {
            self.runs.resolve_legacy_model(id).await?;
        }
        if let Some(origin) = origin {
            self.stamp_origin(&family, origin).await?;
        }
        let (store, roster, root, into) = (
            self.store.clone(),
            self.agents.roster(),
            root.to_owned(),
            into.to_owned(),
        );
        let out = into.clone();
        let (mut manifest, left) = tokio::task::spawn_blocking(move || {
            let (counted, _) = read(&store, &roster, &root, &family, conversation, None, most)?;
            if into.exists() {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "The move's staging folder is already here.",
                ));
            }
            let parent = into.parent().ok_or(ErrorKind::InvalidInput)?;
            files::private_folder(parent)?;
            let stage = tempfile::tempdir_in(parent)?;
            let (manifest, left) = read(
                &store,
                &roster,
                &root,
                &family,
                conversation,
                Some(stage.path()),
                most,
            )?;
            if manifest.digest != counted.digest {
                return Err(io::Error::other(
                    "The conversation changed while it was packed.",
                ));
            }
            files::write_new(
                &stage.path().join("carry.json"),
                &serde_json::to_vec(&manifest)?,
            )?;
            fs::rename(stage.path(), &into)?;
            Ok::<_, io::Error>((manifest, left))
        })
        .await??;
        // Ask once per provider/model. Ordinary IDs need no native catalog work.
        let roster = self.agents.roster();
        let mut aliases = BTreeMap::new();
        for session in &mut manifest.sessions {
            let Some(header) = self.store.read(&session.id).await? else {
                continue;
            };
            let Some(model) = selected_model(&header.into_fields()) else {
                continue;
            };
            let Some(provider) = Provider::of_model(&model.provider) else {
                continue;
            };
            let key = (model.provider.clone(), model.id.clone());
            if !aliases.contains_key(&key) {
                let concrete = if let Some(entry) = roster.find(&provider) {
                    entry.agent.concrete_model(&model.id).await.ok().flatten()
                } else {
                    None
                };
                aliases.insert(key.clone(), concrete);
            }
            if let Some(id) = aliases.get(&key).and_then(Option::as_ref) {
                session.model = Some(ModelSelection {
                    provider: model.provider,
                    id: id.clone(),
                });
            }
        }
        if aliases.values().any(Option::is_some) {
            files::write_atomic(&out.join("carry.json"), &serde_json::to_vec(&manifest)?)?;
        }
        Ok(Packed {
            sessions: manifest
                .sessions
                .into_iter()
                .map(|session| session.id)
                .collect(),
            digest: manifest.digest,
            left,
        })
    }

    pub async fn digest(&self, roots: &[String], conversation: bool) -> io::Result<String> {
        let family = self.families(roots).await?;
        let root = &roots[0];
        self.settle(&family).await?;
        let (store, roster, root) = (self.store.clone(), self.agents.roster(), root.to_owned());
        tokio::task::spawn_blocking(move || {
            read(
                &store,
                &roster,
                &root,
                &family,
                conversation,
                None,
                u64::MAX,
            )
            .map(|(manifest, _)| manifest.digest)
        })
        .await?
    }

    /// Retain the portable transcript next to the moved chat's trash record.
    pub async fn keep(&self, family: &[String], into: &Path) -> io::Result<()> {
        let family = family.to_vec();
        let (store, into) = (self.store.clone(), into.to_owned());
        tokio::task::spawn_blocking(move || {
            files::remove_tree_synced(&into)?;
            for id in family {
                let folder = store.folder(&id).ok_or(ErrorKind::NotFound)?;
                let dest = into.join(&id);
                files::private_folder(&dest)?;
                transcript(&folder, "", Some(&dest.join("messages.json")), u64::MAX)?;
                let header = fs::read(folder.join("session.json"))?;
                files::write_new(&dest.join("session.json"), &header)?;
            }
            Ok::<_, io::Error>(())
        })
        .await?
    }

    /// Verify the staged bundle, and place its native lanes and portable records.
    /// `keep` is owned by the move worker until it commits or calls undo.
    pub async fn place(
        &self,
        from: &Path,
        keep: &Path,
        directory: &Path,
        root: &str,
        sessions: &[String],
        rewritten: BTreeMap<String, Vec<Value>>,
        queued: BTreeSet<String>,
        chat: bool,
        project_roots: Vec<String>,
    ) -> io::Result<Placement> {
        self.place_on(from, keep, directory, root, sessions, rewritten, queued, chat, false, project_roots).await
    }

    pub async fn place_on(
        &self,
        from: &Path,
        keep: &Path,
        directory: &Path,
        root: &str,
        sessions: &[String],
        rewritten: BTreeMap<String, Vec<Value>>,
        queued: BTreeSet<String>,
        chat: bool,
        waits: bool,
        project_roots: Vec<String>,
    ) -> io::Result<Placement> {
        let placing = self.placement.clone().lock_owned().await;
        let (path, id) = (from.to_owned(), root.to_owned());
        let project = !project_roots.is_empty();
        let mut verified = tokio::task::spawn_blocking(move || verify_manifest(&path, &id, &project_roots)).await??;
        verified.project = project;
        let manifest = &mut verified.manifest;
        if manifest
            .sessions
            .iter()
            .map(|session| &session.id)
            .ne(sessions.iter())
        {
            return Err(invalid("Its conversations aren't its own."));
        }
        let mut roster = self.agents.roster();
        let mut hosts = BTreeMap::new();
        let providers = manifest
            .lanes
            .iter()
            .map(|lane| lane.provider.clone())
            .chain(
                verified
                    .headers
                    .values()
                    .filter_map(selected_model)
                    .map(|model| Provider::slot(&model.provider)),
            )
            .collect::<BTreeSet<_>>();
        for name in providers {
            let Some(provider) = Provider::of_model(&name) else {
                continue;
            };
            if waits && provider.account != "default" && roster.find(&provider).is_none() {
                self.agents.arriving_account(provider.clone()).await?;
                roster = self.agents.roster();
            }
            if let Some(entry) = roster.find(&provider) {
                hosts.insert(
                    name,
                    (entry.account.provider().to_string(), entry.agent.clone()),
                );
            }
        }
        for session in &mut manifest.sessions {
            let Some(model) = session.model.as_ref() else {
                continue;
            };
            let available = if let Some((_, host)) = hosts.get(&Provider::slot(&model.provider)) {
                host.models(false).await.ok().is_some_and(|models| {
                    models.models.iter().any(|candidate| {
                        model.id == candidate.id
                            || candidate.aliases.iter().any(|alias| model.id == *alias)
                    })
                })
            } else {
                false
            };
            if !available {
                session.model = None;
            }
        }
        let (store, from, keep, directory) = (
            self.store.clone(),
            from.to_owned(),
            keep.to_owned(),
            directory.to_owned(),
        );
        let settings = self.store.child_settings().await?;
        let placed = placement_work(placing, move || {
            let here = kuvo_store::session_rules::Here::read(&settings.home, matches!(settings.location, crate::permissions::ConfigLocation::Desktop));
            let result = place_now(
                &store, &roster, &hosts, &verified, &from, &keep, &directory, &rewritten, &queued, chat, &here,
            );
            if result.is_err() {
                let _ = undo_now(&store, &keep);
            }
            result
        })
        .await??;
        for id in sessions {
            // (Listed again at once, not only once the folder's watch tells of them.)
            self.store.listed.written(id);
            if let Some(header) = self.store.read(id).await? {
                let directory = header.directory().map(str::to_owned);
                let session = header.into_fields();
                self.agents.feed().emit_from(
                    "session.created",
                    json!({"sessionID":id,"session":session}),
                    directory,
                );
            }
        }
        Ok(placed)
    }

    /// Retire only the native paths this move recorded, and never a path another local
    /// conversation uses. A returning conversation owns its files again.
    pub async fn remove_left(
        &self,
        left: Vec<LeftOf>,
        own: Vec<String>,
        back: bool,
    ) -> io::Result<()> {
        let (store, roster) = (self.store.clone(), self.agents.roster());
        let headers = store.headers().await?;
        let live_folders = headers
            .into_iter()
            .filter(|header| !back || !own.iter().any(|id| id == header.id()))
            .filter_map(|header| header.directory().map(str::to_owned))
            .collect::<BTreeSet<_>>();
        tokio::task::spawn_blocking(move || {
            let live = in_use(&store, &roster)?;
            for lane in left {
                let Some(provider) = Provider::of_model(&lane.provider) else {
                    continue;
                };
                let directory = Path::new(&lane.directory);
                let roots = if let Some(entry) = roster.find(&provider) {
                    entry.agent.conversation_roots(directory)
                } else {
                    roster
                        .all()
                        .iter()
                        .filter(|entry| entry.account.kind == provider.kind)
                        .flat_map(|entry| entry.agent.conversation_roots(directory))
                        .collect()
                };
                let remove = |path: &Path| -> io::Result<()> {
                    let authorized = roots.iter().any(|root| {
                        path.strip_prefix(root).is_ok_and(|relative| {
                            !relative.as_os_str().is_empty()
                                && under(root, relative).is_ok_and(|checked| checked == path)
                        })
                    });
                    if !authorized
                        || live
                            .iter()
                            .any(|used| path.starts_with(used) || used.starts_with(path))
                    {
                        return Ok(());
                    }
                    match path.symlink_metadata() {
                        Ok(meta) if meta.is_dir() => files::remove_tree_synced(path),
                        Ok(meta) if meta.is_file() => files::remove_file_synced(path),
                        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                        _ => Err(invalid(
                            "Its conversation has something that isn't a plain file.",
                        )),
                    }
                };
                if !back {
                    for path in &lane.paths {
                        remove(path)?;
                    }
                }
                if !live_folders.contains(&lane.directory)
                    && let Some(memory) = lane.memory
                {
                    remove(&memory)?;
                }
            }
            Ok(())
        })
        .await?
    }

    pub async fn undo(&self, keep: &Path) -> io::Result<()> {
        let placing = self.placement.clone().lock_owned().await;
        let (store, keep) = (self.store.clone(), keep.to_owned());
        let removed = placement_work(placing, move || {
            let removed = files::read(&keep.join("placed.json"))?
                .map(|bytes| serde_json::from_slice::<Placed>(&bytes))
                .transpose()?
                .map(|placed| placed.sessions)
                .unwrap_or_default();
            undo_now(&store, &keep)?;
            Ok::<_, io::Error>(removed)
        })
        .await??;
        for id in removed {
            self.agents
                .feed()
                .emit("session.deleted", json!({"sessionID":id}));
        }
        Ok(())
    }
}

// The waiter can be cancelled while a blocking copy is in progress. The worker
// owns the lock until its last disk write, so rollback can never race that copy.
fn placement_work<T: Send + 'static>(
    guard: tokio::sync::OwnedMutexGuard<()>,
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> tokio::task::JoinHandle<io::Result<T>> {
    tokio::task::spawn_blocking(move || {
        let _placing = guard;
        work()
    })
}

fn invalid(words: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, words.to_owned())
}

fn read(
    store: &SessionStore,
    roster: &Roster,
    root: &str,
    family: &[String],
    conversation: bool,
    into: Option<&Path>,
    mut most: u64,
) -> io::Result<(Manifest, Vec<LeftOf>)> {
    let (mut records, mut lanes, mut sessions, mut left, mut said) =
        (vec![], vec![], vec![], vec![], vec![]);
    for id in family {
        let folder = store.folder(id).ok_or(ErrorKind::NotFound)?;
        let header = read_header(&folder, id)?.ok_or(ErrorKind::NotFound)?;
        let directory = header
            .directory()
            .ok_or_else(|| invalid("The conversation has no working folder."))?
            .to_owned();
        let parent = header.parent().map(str::to_owned);
        let mut agent = read_agent(&folder)?;
        super::subagents::portable(&folder, &mut agent)?;
        let threads = slots(&folder, &header, &mut agent)?.clone();
        // (Those its agents had before stay on this computer, and so does their record.)
        agent.shift_remove(super::native_earlier::KEY);
        // Its agents' places before each prompt go along, as every version reads them. What's noted of
        // the files doesn't: the files themselves are kept on this computer.
        super::undo_rows::Old::remove(&mut agent);
        agent.shift_remove(super::undo_rows::MOVING);
        agent.shift_remove(super::undo_rows::MOVING_REDO);
        super::undo_rows::read(&folder, |undo| super::undo_rows::Old::write_places(undo, &mut agent))?;
        if let Some(line) = store.kept_lines.read(id)? {
            line.put_in_to_move(&mut agent)?;
        }
        let fields = header.into_fields();
        let metadata = fields.get("metadata").cloned();
        let archived = fields
            .get("time")
            .and_then(|value| value.get("archived"))
            .or_else(|| metadata.as_ref().and_then(|meta| meta.get("kuvo.archived")))
            .or_else(|| {
                metadata
                    .as_ref()
                    .and_then(|meta| meta.pointer("/kuvo/archived"))
            });
        said.push(json!([id, fields.get("title"), fields.get("model"), archived]).to_string());
        sessions.push(CarriedSession {
            id: id.clone(),
            parent,
            metadata: metadata.clone(),
            model: None,
        });
        let relative = format!("sessions/{id}/messages.json");
        let target = into.map(|into| into.join(&relative));
        let proof = transcript(&folder, &relative, target.as_deref(), most)?;
        spend(&mut most, proof.size)?;
        records.push(proof);
        if let Some(into) = into {
            files::write_new(
                &into.join(format!("sessions/{id}/session.json")),
                &serde_json::to_vec(&FORMAT.encode(fields))?,
            )?;
            files::write_new(
                &into.join(format!("sessions/{id}/agent.json")),
                &serde_json::to_vec(&agent)?,
            )?;
        }
        for (provider, slot) in threads {
            let Some(state) = slot["state"].as_object().filter(|state| !state.is_empty()) else {
                continue;
            };
            let known = Provider::of_model(&provider).and_then(|provider| roster.find(&provider));
            let (inventory, why) = if !conversation {
                (Inventory::Handover, Some(Why::LeftOut))
            } else if let Some(entry) = known {
                (
                    entry.agent.conversation_files(
                        Path::new(&directory),
                        metadata.as_ref().unwrap_or(&Value::Null),
                        state,
                    ),
                    None,
                )
            } else {
                (Inventory::Handover, Some(Why::UnknownAgent))
            };
            let mut lane = Lane {
                provider: provider.clone(),
                session: id.clone(),
                how: How::Handover,
                why,
                items: vec![],
                memory: false,
                files: 0,
                bytes: 0,
                list: vec![],
            };
            match inventory {
                Inventory::Unstarted => continue,
                Inventory::Missing => lane.why = Some(Why::Missing),
                Inventory::NotPlain(_) => return Err(invalid("Its conversation isn't in plain files.")),
                Inventory::Handover => {
                    if lane.why.is_none() {
                        lane.why = Some(Why::NotCarried)
                    }
                }
                Inventory::Files(native) => {
                    lane.how = How::Files;
                    let prefix = format!("lanes/{}", lanes.len());
                    for item in &native.items {
                        lane.items.push(item.name.clone());
                        let name = clean(&item.name)?;
                        copy_tree(
                            &item.path,
                            &format!("{prefix}/conversation/{}", wire(&name)),
                            into,
                            &mut lane.list,
                            &mut most,
                        )?;
                    }
                    if let Some(memory) = &native.memory {
                        lane.memory = true;
                        copy_tree(
                            memory,
                            &format!("{prefix}/memory"),
                            into,
                            &mut lane.list,
                            &mut most,
                        )?;
                    }
                    left.push(LeftOf {
                        provider,
                        paths: native.items.into_iter().map(|item| item.path).collect(),
                        memory: native.memory.filter(|_| !native.memory_shared),
                        directory: directory.clone(),
                    });
                    lane.files = lane.list.len();
                    lane.bytes = lane.list.iter().map(|file| file.size).sum();
                }
            }
            lanes.push(lane);
        }
    }
    let digest = digest_of(&records, &lanes, &said);
    Ok((
        Manifest {
            root: root.into(),
            sessions,
            lanes,
            records,
            digest,
        },
        left,
    ))
}

fn spend(remaining: &mut u64, size: u64) -> io::Result<()> {
    *remaining = remaining
        .checked_sub(size)
        .ok_or_else(|| io::Error::new(ErrorKind::FileTooLarge, "It's too big."))?;
    Ok(())
}

struct Measure {
    file: Option<fs::File>,
    hash: Sha256,
    size: u64,
    most: u64,
}

impl Measure {
    fn new(target: Option<&Path>, most: u64) -> io::Result<Self> {
        let file = target
            .map(|path| {
                files::private_folder(path.parent().ok_or(ErrorKind::InvalidInput)?)?;
                fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(path)
            })
            .transpose()?;
        Ok(Self {
            file,
            hash: Sha256::new(),
            size: 0,
            most,
        })
    }
    fn finish(mut self, path: &str) -> io::Result<FileProof> {
        if let Some(file) = &mut self.file {
            file.flush()?;
            file.sync_all()?;
        }
        Ok(FileProof {
            path: path.into(),
            size: self.size,
            sha256: hex::encode(self.hash.finalize()),
        })
    }
}

impl Write for Measure {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let size = self
            .size
            .checked_add(bytes.len() as u64)
            .filter(|size| *size <= self.most)
            .ok_or_else(|| io::Error::new(ErrorKind::FileTooLarge, "It's too big."))?;
        if let Some(file) = &mut self.file {
            file.write_all(bytes)?;
        }
        self.hash.update(bytes);
        self.size = size;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = &mut self.file {
            file.flush()?;
        }
        Ok(())
    }
}

fn transcript(
    folder: &Path,
    relative: &str,
    target: Option<&Path>,
    most: u64,
) -> io::Result<FileProof> {
    let mut out = Measure::new(target, most)?;
    sqlite::close_progress(folder);
    let db = folder.join(TRANSCRIPT);
    if db.exists() {
        let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
        let mut rows = db
            .prepare("SELECT body FROM message ORDER BY position")
            .map_err(io::Error::other)?;
        let rows = rows
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(io::Error::other)?;
        out.write_all(b"[")?;
        for (index, row) in rows.enumerate() {
            if index != 0 {
                out.write_all(b",")?;
            }
            out.write_all(row.map_err(io::Error::other)?.as_bytes())?;
        }
        out.write_all(b"]")?;
    } else {
        // COMPAT(2027-03-11): Read the JSON transcript when carrying an older conversation. Goes when supported upgrades, restores and rollbacks no longer need the old records.
        let legacy = files::read(&folder.join("messages.json"))?.unwrap_or_else(|| b"[]".to_vec());
        let rows: Vec<Value> = serde_json::from_slice(&legacy)?;
        serde_json::to_writer(&mut out, &rows)?;
    }
    out.finish(relative)
}

fn wire(path: &Path) -> String {
    path.components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn clean(name: &str) -> io::Result<PathBuf> {
    let normalized = name.replace('\\', "/");
    if normalized.is_empty()
        || normalized
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == ".." || part.contains(':'))
    {
        return Err(invalid("Its conversation didn't come whole."));
    }
    let path = PathBuf::from(normalized);
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(invalid("Its conversation didn't come whole."));
    }
    Ok(path)
}

fn copy_tree(
    from: &Path,
    relative: &str,
    into: Option<&Path>,
    proofs: &mut Vec<FileProof>,
    most: &mut u64,
) -> io::Result<()> {
    for (path, size) in native_carry::plain_files(from)? {
        let relative = if path.as_os_str().is_empty() {
            relative.to_owned()
        } else {
            format!("{relative}/{}", wire(&path))
        };
        let source = if path.as_os_str().is_empty() {
            from.to_owned()
        } else {
            from.join(path)
        };
        let target = into.map(|into| into.join(&relative));
        let mut measured = Measure::new(target.as_deref(), *most)?;
        io::copy(&mut files::open_payload(&source)?, &mut measured)?;
        let proof = measured.finish(&relative)?;
        if proof.size != size {
            return Err(io::Error::other(
                "The conversation changed while it was packed.",
            ));
        }
        spend(most, proof.size)?;
        proofs.push(proof);
    }
    Ok(())
}

fn digest_of(records: &[FileProof], lanes: &[Lane], said: &[String]) -> String {
    let mut hash = Sha256::new();
    for file in records {
        hash.update(format!("r {} {} {}\n", file.path, file.size, file.sha256));
    }
    for line in said {
        hash.update(format!("s {line}\n"));
    }
    for lane in lanes {
        hash.update(format!(
            "l {} {} {}\n",
            lane.provider,
            lane.session,
            if lane.how == How::Files {
                "files"
            } else {
                "handover"
            }
        ));
        for file in &lane.list {
            hash.update(format!("f {} {} {}\n", file.path, file.size, file.sha256));
        }
    }
    URL_SAFE_NO_PAD.encode(hash.finalize())
}

struct Verified {
    project: bool,
    manifest: Manifest,
    headers: BTreeMap<String, Map<String, Value>>,
}
#[cfg(test)]
fn manifest(from: &Path, root: &str) -> io::Result<Verified> {
    verify_manifest(from, root, &[])
}

fn verify_manifest(from: &Path, root: &str, project_roots: &[String]) -> io::Result<Verified> {
    let manifest: Manifest =
        serde_json::from_reader(files::open_payload(&from.join("carry.json"))?)?;
    if manifest.root != root || !valid_id(root) {
        return Err(invalid("Its conversations aren't its own."));
    }
    let mut ids = BTreeSet::new();
    let mut said = Vec::new();
    let mut headers = BTreeMap::new();
    for session in &manifest.sessions {
        if !valid_id(&session.id)
            || ids.contains(&session.id)
            || session.id == root && session.parent.is_some()
            || session
                .parent
                .as_ref()
                .is_some_and(|parent| !ids.contains(parent))
        {
            return Err(invalid("Its conversations aren't its own."));
        }
        let folder = under(from, &clean(&format!("sessions/{}", session.id))?)?;
        let header = read_header(&folder, &session.id)?.ok_or(ErrorKind::InvalidData)?;
        // (Each one after the root is a subagent's of one before it, or a side chat beside one.)
        let side = header.side_of().filter(|main| ids.contains(*main));
        if header.parent() != session.parent.as_deref()
            || if project_roots.contains(&session.id) {
                session.parent.is_some() || header.side_of().is_some()
            } else {
                session.id != root && session.parent.is_none() && side.is_none()
            }
        {
            return Err(invalid("Its conversations aren't its own."));
        }
        ids.insert(session.id.clone());
        let fields = header.into_fields();
        let metadata = fields.get("metadata");
        let archived = fields
            .get("time")
            .and_then(|value| value.get("archived"))
            .or_else(|| metadata.and_then(|meta| meta.get("kuvo.archived")))
            .or_else(|| metadata.and_then(|meta| meta.pointer("/kuvo/archived")));
        said.push(
            json!([
                session.id,
                fields.get("title"),
                fields.get("model"),
                archived
            ])
            .to_string(),
        );
        headers.insert(session.id.clone(), fields);
    }
    if manifest
        .sessions
        .first()
        .is_none_or(|session| session.id != root)
    {
        return Err(invalid("Its conversations aren't its own."));
    }
    let mut seen = BTreeSet::new();
    for record in &manifest.records {
        if !manifest
            .sessions
            .iter()
            .any(|session| record.path == format!("sessions/{}/messages.json", session.id))
            || !seen.insert(record.path.clone())
        {
            return Err(invalid("Its conversation didn't come whole."));
        }
        checked(from, record)?;
    }
    if manifest.records.len() != manifest.sessions.len() {
        return Err(invalid("Its conversation didn't come whole."));
    }
    let mut slots = BTreeSet::new();
    for (index, lane) in manifest.lanes.iter().enumerate() {
        if !ids.contains(&lane.session)
            || !slots.insert((&lane.session, &lane.provider))
            || lane.files != lane.list.len()
            || lane.bytes != lane.list.iter().map(|file| file.size).sum::<u64>()
        {
            return Err(invalid("Its conversation didn't come whole."));
        }
        if lane.how == How::Handover
            && (!lane.items.is_empty() || !lane.list.is_empty() || lane.memory)
        {
            return Err(invalid("Its conversation didn't come whole."));
        }
        for file in &lane.list {
            let conversation = format!("lanes/{index}/conversation/");
            let memory = format!("lanes/{index}/memory");
            let within = file.path.strip_prefix(&conversation).is_some_and(|path| {
                lane.items.iter().any(|item| {
                    path == item
                        || path
                            .strip_prefix(item)
                            .is_some_and(|rest| rest.starts_with('/'))
                })
            }) || lane.memory
                && (file.path == memory
                    || file
                        .path
                        .strip_prefix(&memory)
                        .is_some_and(|rest| rest.starts_with('/')));
            if !within || !seen.insert(file.path.clone()) {
                return Err(invalid("Its conversation didn't come whole."));
            }
            checked(from, file)?;
        }
    }
    if digest_of(&manifest.records, &manifest.lanes, &said) != manifest.digest {
        return Err(invalid("Its conversation didn't come whole."));
    }
    Ok(Verified {
        manifest,
        headers,
        project: false,
    })
}

fn checked(from: &Path, proof: &FileProof) -> io::Result<()> {
    let path = under(from, &clean(&proof.path)?)?;
    let mut input = files::open_payload(&path)?;
    let mut measure = Measure::new(None, proof.size)?;
    io::copy(&mut input, &mut measure)?;
    let found = measure.finish(&proof.path)?;
    if found.size != proof.size || found.sha256 != proof.sha256 {
        return Err(invalid("A file of its conversation didn't come whole."));
    }
    Ok(())
}

fn under(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut path = root.to_owned();
    for part in relative.components() {
        let Component::Normal(part) = part else {
            return Err(invalid("Its conversation didn't come whole."));
        };
        path.push(part);
        if path
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(invalid("Its conversation didn't come whole."));
        }
    }
    Ok(path)
}

#[derive(Default, Deserialize, Serialize)]
struct Placed {
    sessions: Vec<String>,
    files: Vec<PlacedFile>,
}

#[derive(Deserialize, Serialize)]
struct PlacedFile {
    dest: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced: Option<PathBuf>,
}

impl Placed {
    fn save(&self, keep: &Path) -> io::Result<()> {
        files::write_atomic(&keep.join("placed.json"), &serde_json::to_vec(self)?)
    }
}

/// Read paths in the syntax of the computer the conversation came from.
/// An unrelated folder, missing subdirectory or link maps to the project root.
fn in_project(root: &str, old: &str, here: &Path) -> Option<PathBuf> {
    let root = root.replace('\\', "/");
    let old = old.replace('\\', "/");
    let tail = old
        .strip_prefix(root.trim_end_matches('/'))?
        .strip_prefix('/')?;
    let mut folder = here.to_owned();
    for name in tail.split('/') {
        if matches!(name, "" | "." | "..")
            || name.contains(':')
            || name.eq_ignore_ascii_case(".git")
        {
            return None;
        }
        folder.push(name);
        if !fs::symlink_metadata(&folder).ok()?.is_dir() {
            return None;
        }
    }
    Some(folder)
}

fn location(header: &Map<String, Value>) -> Option<&str> {
    header
        .get("location")
        .and_then(|l| l.get("directory"))
        .or_else(|| header.get("directory"))?
        .as_str()
}

fn place_now(
    store: &SessionStore,
    roster: &Roster,
    hosts: &BTreeMap<String, (String, Arc<dyn Agent>)>,
    verified: &Verified,
    from: &Path,
    keep: &Path,
    directory: &Path,
    rewritten: &BTreeMap<String, Vec<Value>>,
    queued: &BTreeSet<String>,
    chat: bool,
    here: &kuvo_store::session_rules::Here,
) -> io::Result<Placement> {
    let manifest = &verified.manifest;
    files::private_folder(keep)?;
    if keep.join("placed.json").exists() {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "The move was already placed.",
        ));
    }
    // Placement and undo share a lock. An earlier process can die between
    // mkdir and recording its claim. Only rmdir can discard that orphan
    // without taking even one file from an existing conversation.
    for session in &manifest.sessions {
        let conflict = || io::Error::new(ErrorKind::AlreadyExists, "Its conversations are here already.");
        let folder = store.folder(&session.id).ok_or_else(conflict)?;
        match fs::symlink_metadata(&folder) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(meta) if !meta.is_dir() => return Err(conflict()),
            Ok(_) => match files::remove_empty_dir_synced(&folder) {
                Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => return Err(conflict()),
                result => result?,
            },
        }
    }
    let used = in_use(store, roster)?;
    let mut placed = Placed::default();
    let (mut came, mut final_model) = (None, None);
    placed.save(keep)?;
    for session in &manifest.sessions {
        let source = under(from, &clean(&format!("sessions/{}", session.id))?)?;
        let mut header = verified
            .headers
            .get(&session.id)
            .cloned()
            .ok_or(ErrorKind::InvalidData)?;
        if session.id == manifest.root {
            came = selected_model(&header);
        }
        let subfolder = if verified.project && session.id != manifest.root {
            verified
                .headers
                .get(&manifest.root)
                .and_then(location)
                .zip(location(&header))
                .and_then(|(root, old)| in_project(root, old, directory))
        } else {
            None
        };
        let directory = subfolder.as_deref().unwrap_or(directory);
        place_header(&mut header, directory, chat);
        kuvo_store::session_rules::arrive(&mut header, here);
        let mut agent = read_agent(&source)?;
        // (An earlier Kuvo sends its notes of the files along.)
        for key in [super::undo_rows::FILES, super::undo_rows::MEMORY, super::undo_rows::MOVING, super::undo_rows::MOVING_REDO, super::native_earlier::KEY].into_iter().chain(super::snapshot_notes::REVERT) {
            agent.remove(key);
        }
        let threads = agent
            .get("threads")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut kept = Map::new();
        let selected_provider = selected_model(&header).map(|model| model.provider);
        let selected = selected_provider.as_deref().map(Provider::slot);
        if let Some(concrete) = session
            .model
            .as_ref()
            .filter(|model| Some(model.provider.as_str()) == selected_provider.as_deref())
        {
            header["model"]["id"] = json!(concrete.id);
        }
        let mut threads = threads.into_iter().collect::<Vec<_>>();
        threads.sort_by_key(|(provider, _)| Some(provider.as_str()) == selected.as_deref());
        for (provider, slot) in threads {
            let host = hosts.get(&provider);
            let here = host
                .map(|(provider, _)| provider.as_str())
                .unwrap_or(&provider)
                .to_owned();
            let lane = manifest
                .lanes
                .iter()
                .enumerate()
                .find(|(_, lane)| lane.session == session.id && lane.provider == provider);
            if let Some((index, lane)) = lane.filter(|(_, lane)| lane.how == How::Files) {
                let Some((_, host)) = host else {
                    return Err(invalid(
                        "Its coding agent isn't here to take its conversation.",
                    ));
                };
                let metadata = header.get("metadata").unwrap_or(&Value::Null);
                let state = slot["state"]
                    .as_object()
                    .ok_or_else(|| invalid("Its conversation didn't come whole."))?;
                for file in &lane.list {
                    let prefix = format!("lanes/{index}/conversation/");
                    let memory = format!("lanes/{index}/memory");
                    let (dest, merges) = if let Some(name) = file.path.strip_prefix(&prefix) {
                        // A folder item can have files underneath it. The native
                        // adapter validates the item itself, not a path sent by a peer.
                        let item = lane
                            .items
                            .iter()
                            .find(|item| {
                                name == item.as_str()
                                    || name
                                        .strip_prefix(item.as_str())
                                        .is_some_and(|rest| rest.starts_with('/'))
                            })
                            .ok_or_else(|| invalid("Its conversation didn't come whole."))?;
                        let target = host
                            .conversation_item(directory, metadata, state, item)
                            .ok_or_else(|| invalid("Its conversation didn't come whole."))?;
                        let dest = if name == item {
                            target
                        } else {
                            under(&target, &clean(&name[item.len() + 1..])?)?
                        };
                        (dest, false)
                    } else {
                        let (root, merges) =
                            host.conversation_memory(directory, metadata, state)
                                .ok_or_else(|| invalid("Its conversation didn't come whole."))?;
                        let dest = if file.path == memory {
                            root
                        } else {
                            under(
                                &root,
                                &clean(
                                    file.path
                                        .strip_prefix(&format!("{memory}/"))
                                        .ok_or(ErrorKind::InvalidData)?,
                                )?,
                            )?
                        };
                        (dest, merges)
                    };
                    // Never replace a native conversation that a local session uses.
                    if used
                        .iter()
                        .any(|path| dest.starts_with(path) || path.starts_with(&dest))
                    {
                        return Err(io::Error::new(
                            ErrorKind::AlreadyExists,
                            "Its conversation is one here already.",
                        ));
                    }
                    put(from, &dest, file, merges, &mut placed, keep)?;
                }
                kept.insert(here.clone(), slot);
            } else {
                kept.insert(here.clone(), json!({"state":{}}));
            }
        }
        if let Some(provider) = selected.as_deref()
            && Provider::of_model(provider)
                .is_some_and(|provider| provider.kind != crate::accounts::AgentKind::OpenCode)
            && let Some((here, _)) = hosts.get(provider)
        {
            header["model"]["providerID"] = json!(here);
        }
        if session.id == manifest.root {
            final_model = selected_model(&header);
        }
        agent.insert("threads".into(), Value::Object(kept));
        // The move puts these waiting messages in the destination's durable box
        // queue. Keeping a second copy in the agent's line would make its next
        // handoff look delivered already.
        if queued.contains(&session.id) {
            agent.remove("inbox");
        }
        let destination = store.folder(&session.id).ok_or(ErrorKind::NotFound)?;
        // A directory is claimed before its contents are published. A concurrent
        // arrival cannot be mistaken for one we created and later undo it.
        files::private_folder(&store.root)?;
        fs::create_dir(&destination)?;
        #[cfg(test)]
        tests::at_cut("created");
        files::private_folder(&destination)?;
        placed.sessions.push(session.id.clone());
        placed.save(keep)?;
        #[cfg(test)]
        tests::at_cut("claim");
        store.kept_lines.arrives(&session.id, &mut agent)?;
        #[cfg(test)]
        tests::at_cut("waiting");
        let stage = tempfile::tempdir_in(&destination)?;
        files::private_folder(stage.path())?;
        let record = files::NewPayload::create(&stage, "agent.json")?;
        record.file().write_all(&serde_json::to_vec(&agent)?)?;
        #[cfg(test)]
        tests::at_cut("agent");
        let mut drafts = vec![record];
        let proof = manifest
            .records
            .iter()
            .find(|proof| proof.path == format!("sessions/{}/messages.json", session.id))
            .ok_or(ErrorKind::InvalidData)?;
        let legacy = files::NewPayload::create(&stage, "messages.json")?;
        let expected = if let Some(messages) = rewritten.get(&session.id) {
            // The rewritten rows have a different digest from the bundle's.
            let mut measured = Measure::new(None, u64::MAX)?;
            measured.file = Some(legacy.file().try_clone()?);
            let mut out = io::BufWriter::new(&mut measured);
            serde_json::to_writer(&mut out, messages)?;
            out.flush()?;
            drop(out);
            hex::encode(measured.hash.finalize())
        } else {
            io::copy(&mut files::open_payload(&under(from, &clean(&proof.path)?)?)?, &mut legacy.file())?;
            proof.sha256.clone()
        };
        #[cfg(test)]
        tests::at_cut("array");
        stage_transcript(store, &session.id, &stage, legacy, &expected, &mut drafts)?;
        // Only the header wakes the list. It must find the agent and all the messages already there.
        #[cfg(test)]
        tests::at_cut("verified");
        files::publish_new_with_header(
            stage, drafts, &destination.join("session.json"), &serde_json::to_vec(&FORMAT.encode(header))?,
        )?;
        #[cfg(test)]
        tests::at_cut("listed");
    }
    Ok(Placement {
        sessions: manifest
            .sessions
            .iter()
            .map(|session| session.id.clone())
            .collect(),
        digest: manifest.digest.clone(),
        came,
        model: final_model,
    })
}

fn stage_transcript(
    store: &SessionStore,
    id: &str,
    stage: &tempfile::TempDir,
    legacy: files::NewPayload,
    expected: &str,
    drafts: &mut Vec<files::NewPayload>,
) -> io::Result<()> {
    let path = stage.path().join("messages.json");
    if file_hash(&path)? != expected {
        return Err(invalid("Its conversation didn't come whole."));
    }
    // Match only an empty array, without loading a nonempty transcript into memory.
    let array = io::BufReader::new(files::open_payload(&path)?);
    if serde_json::from_reader::<_, [Value; 0]>(array).is_ok() {
        return Ok(());
    }
    // COMPAT(2027-03-11): keep the array for rollback, or when conversion failed.
    // A partial database is never one of the published names. Goes with `arrays`.
    match arrays::stage_move(stage, id, store.attachments().as_deref()) {
        Ok(database) => {
            drafts.push(database);
            if !store.home().is_some_and(|home| kuvo_store::kuvo_updates::on_trial(&home)) {
                return Ok(());
            }
        }
        Err(error) => {
            // The conversion itself may have failed reading the only copy
            // we're about to publish. Prove it is still readable and whole.
            super::visit_legacy_rows(files::open_payload(&path)?, &mut |_| {})?;
            if file_hash(&path)? != expected {
                return Err(invalid("Its conversation didn't come whole."));
            }
            eprintln!("Kuvo couldn't take in the transcript of {id}: {error}");
        }
    }
    drafts.push(legacy);
    Ok(())
}

fn in_use(store: &SessionStore, roster: &Roster) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let entries = match fs::read_dir(&store.root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(paths),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let Some(id) = entry
            .file_name()
            .to_str()
            .filter(|id| valid_id(id))
            .map(str::to_owned)
        else {
            continue;
        };
        let folder = entry.path();
        let Some(header) = read_header(&folder, &id)? else {
            continue;
        };
        let Some(directory) = header.directory().map(PathBuf::from) else {
            continue;
        };
        let mut agent = read_agent(&folder)?;
        let threads = slots(&folder, &header, &mut agent)?.clone();
        let fields = header.into_fields();
        let metadata = fields.get("metadata").unwrap_or(&Value::Null);
        for (provider, slot) in threads {
            let Some(state) = slot["state"].as_object() else {
                continue;
            };
            if let Some(entry) =
                Provider::of_model(&provider).and_then(|provider| roster.find(&provider))
            {
                match entry.agent.conversation_files(&directory, metadata, state) {
                    Inventory::Files(native) => paths.extend(native.items.into_iter().map(|item| item.path)),
                    Inventory::NotPlain(reserved) => paths.extend(reserved),
                    _ => {}
                }
            }
        }
    }
    Ok(paths)
}

fn put(
    from: &Path,
    dest: &Path,
    proof: &FileProof,
    merges: bool,
    placed: &mut Placed,
    keep: &Path,
) -> io::Result<()> {
    let source = under(from, &clean(&proof.path)?)?;
    let mut dest = dest.to_owned();
    if merges && dest.symlink_metadata().is_ok() {
        if file_hash(&dest).ok().as_deref() == Some(&proof.sha256) {
            return Ok(());
        }
        dest = dest.with_file_name(format!(
            "moved-{}-{}",
            &proof.sha256[..8],
            dest.file_name().unwrap_or_default().to_string_lossy()
        ));
        if dest.symlink_metadata().is_ok() {
            if file_hash(&dest).ok().as_deref() == Some(&proof.sha256) {
                return Ok(());
            }
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "A memory file is already there.",
            ));
        }
    }
    let replaced = match dest.symlink_metadata() {
        Ok(meta) if meta.is_file() => {
            Some(keep.join("replaced").join(placed.files.len().to_string()))
        }
        Ok(_) => return Err(invalid("Its conversation didn't come whole.")),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    placed.files.push(PlacedFile {
        dest: dest.clone(),
        sha256: Some(proof.sha256.clone()),
        replaced: replaced.clone(),
    });
    placed.save(keep)?;
    if let Some(replaced) = replaced {
        files::create_private_dirs(replaced.parent().ok_or(ErrorKind::InvalidData)?)?;
        files::replace_synced(&dest, &replaced)?;
    }
    files::write_generated_new(&dest, |out| {
        io::copy(&mut files::open_payload(&source)?, out).map(|_| ())
    })?;
    if file_hash(&dest)? != proof.sha256 {
        return Err(invalid("A file of its conversation didn't copy whole."));
    }
    Ok(())
}

fn file_hash(path: &Path) -> io::Result<String> {
    let mut input = files::open_payload(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}

fn undo_now(store: &SessionStore, keep: &Path) -> io::Result<()> {
    let Some(bytes) = files::read(&keep.join("placed.json"))? else {
        return Ok(());
    };
    let mut placed: Placed = serde_json::from_slice(&bytes)?;
    while let Some(id) = placed.sessions.last() {
        let folder = store.folder(id).ok_or(ErrorKind::InvalidData)?;
        let rewriting = super::rewrites::begin(&folder);
        store.kept_lines.forget(id)?;
        sqlite::retire_agent_session(&folder)?;
        drop(rewriting);
        placed.sessions.pop();
        placed.save(keep)?;
    }
    while let Some(file) = placed.files.last() {
        let has_backup = file.replaced.as_ref().is_some_and(|path| path.exists());
        // If the journal was written before a replacement occurred, its old file is still here.
        if file.replaced.is_none() || has_backup {
            if file
                .sha256
                .as_ref()
                .is_some_and(|hash| file_hash(&file.dest).ok().as_ref() == Some(hash))
            {
                files::remove_file_synced(&file.dest)?;
            }
            if let Some(replaced) = file.replaced.as_ref().filter(|_| has_backup) {
                if file.dest.exists() {
                    return Err(io::Error::other(
                        "Its conversation changed before the move could be taken back.",
                    ));
                }
                files::replace_synced(replaced, &file.dest)?;
            }
        }
        placed.files.pop();
        placed.save(keep)?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::session_store::MessageOrder;

    #[test]
    fn a_project_family_keeps_its_relative_folders_between_systems() {
        let here = tempfile::tempdir().unwrap();
        let child = here.path().join("api");
        fs::create_dir(&child).unwrap();
        for (root, away) in [
            (r"C:\Users\test\site", r"C:\Users\test\site\api"),
            ("/Users/test/site", "/Users/test/site/api"),
        ] {
            assert_eq!(in_project(root, away, here.path()), Some(child.clone()));
        }
        for path in [
            "/site/../api",
            "/site-backup/api",
            "/site/.git",
            "/site/absent",
        ] {
            assert!(in_project("/site", path, here.path()).is_none());
        }
    }

    const CUT: &str = "KUVO_TEST_PLACEMENT_STEP";

    pub(in crate::session_store) fn at_cut(step: &str) {
        if std::env::var(CUT).as_deref() == Ok(step) {
            println!("stop at {step}");
            io::stdin().read_line(&mut String::new()).unwrap();
            panic!("the parent did not stop placement");
        }
    }

    #[tokio::test]
    async fn an_interrupted_import_can_be_undone_at_every_step() {
        use std::{io::{BufRead, BufReader}, process::{Command, Stdio}};
        let id = "ses_brought";
        let roster = Roster::default();
        if std::env::var_os(CUT).is_some() {
            let root = std::env::current_dir().unwrap();
            let target = SessionStore::new(root.join("agents/sessions"));
            let source = root.join("bundle");
            let verified = manifest(&source, id).unwrap();
            blocking(|| place_now(
                &target, &roster, &BTreeMap::new(), &verified, &source, &root.join("keep"),
                &root.join("work"), &BTreeMap::new(), &BTreeSet::new(), true, &kuvo_store::session_rules::Here::read(&root, true),
            )).unwrap();
            panic!("missed cut");
        }
        let home = tempfile::tempdir().unwrap();
        let source = SessionStore::new(home.path().join("source"));
        let header = json!({"id":id,"location":{"directory":home.path()}});
        source.create(header.as_object().unwrap().clone()).await.unwrap();
        let rows = vec![json!({"type":"user","id":"msg_first","text":"Stay"}), json!({"type":"idle","id":"msg_end"})];
        source.write_messages(id, rows.clone()).await.unwrap();
        let input = crate::inbox::Input::new("msg_next".into(), "Next".into(), Vec::new(), crate::inbox::Delivery::Queue);
        files::write_new(&source.folder(id).unwrap().join("agent.json"), &serde_json::to_vec(&json!({"inbox":[input]})).unwrap()).unwrap();
        let bundle = home.path().join("bundle");
        files::private_folder(&bundle).unwrap();
        let (packed, _) = blocking(|| read(&source, &roster, id, &[id.into()], false, Some(&bundle), u64::MAX)).unwrap();
        files::write_new(&bundle.join("carry.json"), &serde_json::to_vec(&packed).unwrap()).unwrap();
        for step in ["created", "claim", "waiting", "agent", "array", "imported", "closed", "verified", "listed"] {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["an_interrupted_import_can_be_undone_at_every_step", "--nocapture"])
                .current_dir(home.path()).env(CUT, step)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let output = child.stdout.take().unwrap();
            let (sent, event) = std::sync::mpsc::channel();
            let reader = std::thread::spawn(move || {
                let stopped = BufReader::new(output).lines().any(|line| line.unwrap().contains(&format!("stop at {step}")));
                let _ = sent.send(stopped);
            });
            let stopped = event.recv_timeout(std::time::Duration::from_secs(30));
            if !matches!(stopped, Ok(false)) {
                let _ = child.kill();
            }
            let status = child.wait().unwrap();
            reader.join().unwrap();
            assert!(stopped.expect("placement stalled") && !status.success(), "{step}");
            let target = SessionStore::new(home.path().join("agents/sessions"));
            if step == "listed" {
                assert_eq!(target.message_page(id, None, 10, MessageOrder::OldestFirst).await.unwrap().unwrap().messages, rows);
                assert_eq!(target.line(id).await.unwrap().unwrap()[0].id, "msg_next");
            } else {
                assert!(target.listing().await.unwrap().is_empty(), "{step}");
            }
            let keep = home.path().join("keep");
            blocking(|| undo_now(&target, &keep)).unwrap();
            if step == "created" {
                // The journal couldn't claim this folder. A later arrival can use it.
                let verified = manifest(&bundle, id).unwrap();
                let retry = home.path().join("retry");
                blocking(|| place_now(
                    &target, &roster, &BTreeMap::new(), &verified, &bundle, &retry,
                    &home.path().join("work"), &BTreeMap::new(), &BTreeSet::new(), true, &kuvo_store::session_rules::Here::read(home.path(), true),
                )).unwrap();
                blocking(|| undo_now(&target, &retry)).unwrap();
            }
            assert!(!target.folder(id).unwrap().exists());
            fs::remove_dir_all(keep).unwrap();
        }
    }

    #[tokio::test]
    async fn a_taken_back_placement_waits_for_its_blocking_writer_before_undo() {
        let lock = Arc::new(Mutex::new(()));
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, hold) = tokio::sync::oneshot::channel();
        let guard = lock.clone().lock_owned().await;
        let work = placement_work(guard, move || {
            entered.send(()).unwrap();
            hold.blocking_recv().unwrap();
            Ok(())
        });
        started.await.unwrap();
        drop(work); // The waiting move has been taken back; the write still runs.
        assert!(lock.clone().try_lock_owned().is_err());
        release.send(()).unwrap();
        let undo = lock.clone().lock_owned().await;
        drop(undo);
        assert!(lock.try_lock_owned().is_ok());
    }

    #[test]
    fn native_file_replacement_can_be_undone_and_memory_is_merged() {
        let temp = tempfile::tempdir().unwrap();
        let store = SessionStore::new(temp.path().join("sessions"));
        let from = temp.path().join("stage");
        let keep = temp.path().join("keep");
        let dest = temp.path().join("native").join("conversation.jsonl");
        files::write_new(&from.join("item"), b"new transcript").unwrap();
        files::write_new(&dest, b"old transcript").unwrap();
        let proof = FileProof {
            path: "item".into(),
            size: 14,
            sha256: hex::encode(Sha256::digest(b"new transcript")),
        };
        let mut placed = Placed::default();
        put(&from, &dest, &proof, false, &mut placed, &keep).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new transcript");
        undo_now(&store, &keep).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"old transcript");
        let mut placed = Placed::default();
        put(&from, &dest, &proof, true, &mut placed, &keep).unwrap();
        let beside =
            dest.with_file_name(format!("moved-{}-conversation.jsonl", &proof.sha256[..8]));
        assert_eq!(fs::read(&dest).unwrap(), b"old transcript");
        assert_eq!(fs::read(&beside).unwrap(), b"new transcript");
        undo_now(&store, &keep).unwrap();
        assert!(!beside.exists());
        assert_eq!(fs::read(&dest).unwrap(), b"old transcript");
        let mut placed = Placed::default();
        put(&from, &dest, &proof, true, &mut placed, &keep).unwrap();
        fs::write(&beside, b"The user remembered something new").unwrap();
        undo_now(&store, &keep).unwrap();
        assert_eq!(
            fs::read(&beside).unwrap(),
            b"The user remembered something new"
        );
    }
    /// These wait for the disk, as `spawn_blocking` has them do.
    fn blocking<T: Send>(work: impl FnOnce() -> T + Send) -> T {
        std::thread::scope(|threads| threads.spawn(work).join().unwrap())
    }

    // Every version finds how far an agent was told before each prompt in the record that arrives,
    // wherever this one keeps it. The notes of the files stay with the files.
    #[tokio::test]
    async fn an_agents_places_go_along_in_its_record_and_the_notes_of_the_files_dont() {
        use super::super::undo_rows::{self, About};
        let home = tempfile::tempdir().unwrap();
        let id = "ses_places";
        let source = SessionStore::new(home.path().join("agents/sessions"));
        source.create(json!({"id":id,"location":{"directory":home.path()}}).as_object().unwrap().clone()).await.unwrap();
        source.write_messages(id, vec![json!({"type":"user","id":"msg_first","text":"Stay"})]).await.unwrap();
        let folder = source.folder(id).unwrap();
        let slot = json!({"state":{"codexThread":"thr"},"seen":"msg_first"});
        fs::write(folder.join("agent.json"), json!({"threads":{"codex-cli":slot}}).to_string()).unwrap();
        let told = json!({"seen":"msg_zero","seenSteers":["msg_steer"]});
        let place = told.clone();
        source.change_undo(id, move |undo| {
            undo.keep_place("codex-cli", "msg_first", &place)?;
            undo.set(About::Files, "msg_first", &super::super::snapshot_notes::Note::begun("tree".into(), 5))
        }).await.unwrap();
        assert_eq!(read_agent(&folder).unwrap()["threads"], json!({"codex-cli":slot}));
        let bundle = home.path().join("bundle");
        files::private_folder(&bundle).unwrap();
        blocking(|| read(&source, &Roster::default(), id, &[id.into()], false, Some(&bundle), u64::MAX)).unwrap();
        let record = read_agent(&bundle.join("sessions").join(id)).unwrap();
        assert_eq!(record["threads"]["codex-cli"]["beforePrompts"], json!({"msg_first":told}));
        assert!(!record.contains_key("snapshots") && !record.contains_key("memoryNotes"));
        // Where it arrives, they're found in the record, and are rows once something changes.
        let there = SessionStore::new(home.path().join("there/agents/sessions"));
        there.create(json!({"id":id,"location":{"directory":home.path()}}).as_object().unwrap().clone()).await.unwrap();
        let folder = there.folder(id).unwrap();
        fs::write(folder.join("agent.json"), serde_json::to_vec(&record).unwrap()).unwrap();
        for _ in 0..2 {
            assert_eq!(undo_rows::read(&folder, |undo| undo.place("codex-cli", "msg_first")).unwrap(), Some(told.clone()));
            there.change_undo(id, |undo| undo.remove(About::Files, "msg_none")).await.unwrap();
        }
        assert_eq!(read_agent(&folder).unwrap()["threads"], json!({"codex-cli":slot}));
    }

    #[tokio::test]
    async fn portable_transcript_family_and_undo_are_independent_of_sqlite_pages() {
        let temp = tempfile::tempdir().unwrap();
        let source = SessionStore::new(temp.path().join("source"));
        let target = SessionStore::new(temp.path().join("target"));
        let roster = Roster::default();
        let ids = vec!["ses_root".to_owned(), "ses_child".to_owned()];
        for (index, id) in ids.iter().enumerate() {
            let mut header = json!({"id":id,"title":"Original","location":{"directory":temp.path().join("old")},"model":{"providerID":"codex-cli","id":"test"}});
            if index != 0 {
                header["parentID"] = json!(ids[0]);
            }
            source
                .create(header.as_object().unwrap().clone())
                .await
                .unwrap();
            source
                .write_messages(
                    id,
                    vec![json!({"type":"user","id":format!("msg_{index}"),"text":"A request"})],
                )
                .await
                .unwrap();
            files::write_new(&source.folder(id).unwrap().join("agent.json"), &serde_json::to_vec(&json!({"threads":{"codex-cli":{"state":{"codexThread":"old"},"seen":"msg_old"}},"earlierThreads":[{"provider":"codex-cli","id":"older"}],"inbox":[crate::inbox::Input::new("msg_next".into(), "Next".into(), Vec::new(), crate::inbox::Delivery::Queue)]})).unwrap()).unwrap();
        }
        let stage = temp.path().join("stage");
        files::private_folder(&stage).unwrap();
        let (counted, _) = blocking(|| read(&source, &roster, &ids[0], &ids, false, None, u64::MAX)).unwrap();
        let (packed, _) = blocking(|| read(&source, &roster, &ids[0], &ids, false, Some(&stage), u64::MAX)).unwrap();
        assert_eq!(counted.digest, packed.digest);
        // The threads its agents had before stay on the computer that has them.
        let packed_agent = stage.join("sessions/ses_root/agent.json");
        let mut sent: Value = serde_json::from_slice(&fs::read(&packed_agent).unwrap()).unwrap();
        assert!(sent.get("earlierThreads").is_none());
        assert!(read_agent(&source.folder(&ids[0]).unwrap()).unwrap().contains_key("earlierThreads"));
        // (Nor are they taken from a computer that sends them.)
        sent["earlierThreads"] = json!([{"provider":"codex-cli","id":"older"}]);
        fs::write(&packed_agent, sent.to_string()).unwrap();
        files::write_new(
            &stage.join("carry.json"),
            &serde_json::to_vec(&packed).unwrap(),
        )
        .unwrap();
        let checked = manifest(&stage, &ids[0]).unwrap();
        let here = kuvo_store::session_rules::Here::read(temp.path(), true);
        let dest = temp.path().join("new");
        let keep = temp.path().join("undo");
        let placed = blocking(|| {
            place_now(
                &target, &roster, &BTreeMap::new(), &checked, &stage, &keep, &dest, &BTreeMap::new(), &BTreeSet::new(), true, &here,
            )
        })
        .unwrap();
        assert_eq!(placed.sessions, ids);
        assert_eq!(
            target.read(&ids[0]).await.unwrap().unwrap().directory(),
            dest.to_str()
        );
        assert_eq!(
            target.read(&ids[1]).await.unwrap().unwrap().parent(),
            Some(ids[0].as_str())
        );
        let agent = read_agent(&target.folder(&ids[0]).unwrap()).unwrap();
        assert_eq!(agent["threads"]["codex-cli"]["state"], json!({}));
        assert!(!agent.contains_key("earlierThreads"));
        assert!(!agent.contains_key("inbox"), "its line is in the database");
        assert_eq!(target.line(&ids[0]).await.unwrap().unwrap()[0].id, "msg_next");
        assert!(!target.folder(&ids[0]).unwrap().join("messages.json").exists(), "it's kept as its database only");
        let page = target.message_page(&ids[0], None, 10, MessageOrder::OldestFirst).await.unwrap().unwrap();
        assert_eq!(page.messages[0]["text"], "A request");
        blocking(|| undo_now(&target, &keep)).unwrap();
        assert!(target.read(&ids[0]).await.unwrap().is_none());
        assert!(target.read(&ids[1]).await.unwrap().is_none());
        assert!(source.read(&ids[0]).await.unwrap().is_some());
        fs::write(stage.join("sessions/ses_root/messages.json"), "[]").unwrap();
        assert!(manifest(&stage, &ids[0]).is_err());
    }

    #[test]
    fn a_failed_conversion_cannot_publish_a_truncated_array() {
        let home = tempfile::tempdir().unwrap();
        let store = SessionStore::new(home.path().join("agents/sessions"));
        let stage = tempfile::tempdir_in(home.path()).unwrap();
        let legacy = files::NewPayload::create(&stage, "messages.json").unwrap();
        legacy.file().write_all(br#"[{"type":"user","id":"msg_a"}"#).unwrap();
        let mut drafts = Vec::new();
        let digest = file_hash(&stage.path().join("messages.json")).unwrap();
        assert!(stage_transcript(&store, "ses_brought", &stage, legacy, &digest, &mut drafts).is_err());
        assert!(drafts.is_empty());
        // Even a well-formed empty array can't stand in for a nonempty one.
        let fresh = tempfile::tempdir_in(home.path()).unwrap();
        let legacy = files::NewPayload::create(&fresh, "messages.json").unwrap();
        legacy.file().write_all(b"[]").unwrap();
        let expected = hex::encode(Sha256::digest(br#"[{"type":"user","id":"msg_a"}]"#));
        assert!(stage_transcript(&store, "ses_brought", &fresh, legacy, &expected, &mut drafts).is_err());
        assert!(drafts.is_empty());
    }

    #[test]
    fn a_trial_keeps_the_array_and_a_failed_conversion_keeps_only_the_array() {
        let id = "ses_brought";
        let rows = br#"[{"type":"user","id":"msg_a","text":"Keep me"}]"#;
        for trial in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let store = SessionStore::new(home.path().join("agents/sessions"));
            let folder = store.folder(id).unwrap();
            files::private_folder(&folder).unwrap();
            let stage = tempfile::tempdir_in(&folder).unwrap();
            let legacy = files::NewPayload::create(&stage, "messages.json").unwrap();
            legacy.file().write_all(rows).unwrap();
            if trial {
                files::write_new(&home.path().join("run/previous"), b"previous").unwrap();
            } else {
                // No database can be made under this name.
                fs::create_dir(stage.path().join(TRANSCRIPT)).unwrap();
            }
            let mut drafts = Vec::new();
            let digest = hex::encode(Sha256::digest(rows));
            stage_transcript(&store, id, &stage, legacy, &digest, &mut drafts).unwrap();
            files::publish_new_with_header(stage, drafts, &folder.join("session.json"), b"{}").unwrap();
            assert_eq!(fs::read(folder.join("messages.json")).unwrap(), rows);
            assert_eq!(folder.join(TRANSCRIPT).is_file(), trial);
        }
    }

    #[tokio::test]
    async fn a_damaged_picture_here_never_replaces_the_bytes_of_an_arriving_message() {
        let temp = tempfile::tempdir().unwrap();
        let source = SessionStore::new(temp.path().join("source"));
        let target = SessionStore::new(temp.path().join("target/agents/sessions"));
        let id = "ses_picture";
        let roster = Roster::default();
        let header = json!({"id":id,"location":{"directory":temp.path()}});
        source.create(header.as_object().unwrap().clone()).await.unwrap();
        let rows = vec![json!({"type":"user","id":"msg_1","files":[{"mime":"image/png","data":"YWJj"}]})];
        source.write_messages(id, rows.clone()).await.unwrap();
        let bundle = temp.path().join("bundle");
        files::private_folder(&bundle).unwrap();
        let (packed, _) = blocking(|| read(&source, &roster, id, &[id.into()], false, Some(&bundle), u64::MAX)).unwrap();
        files::write_new(&bundle.join("carry.json"), &serde_json::to_vec(&packed).unwrap()).unwrap();
        let verified = manifest(&bundle, id).unwrap();
        let pictures = target.attachments().unwrap().join(id).join(kuvo_store::once::TRANSCRIPT_PICTURES);
        files::private_folder(&pictures).unwrap();
        let picture = pictures.join(format!("{:x}.png", Sha256::digest(b"abc")));
        fs::write(&picture, b"ab").unwrap();
        blocking(|| place_now(
            &target, &roster, &BTreeMap::new(), &verified, &bundle, &temp.path().join("keep"),
            &temp.path().join("work"), &BTreeMap::new(), &BTreeSet::new(), true, &kuvo_store::session_rules::Here::read(temp.path(), true),
        )).unwrap();
        let page = target.message_page(id, None, 10, MessageOrder::OldestFirst).await.unwrap().unwrap();
        assert_eq!(page.messages, rows);
        assert_eq!(fs::read(picture).unwrap(), b"ab");
    }

    #[tokio::test]
    async fn moving_an_empty_conversation_keeps_it_empty_until_its_first_message() {
        let temp = tempfile::tempdir().unwrap();
        let source = SessionStore::new(temp.path().join("source"));
        let target = SessionStore::new(temp.path().join("target/agents/sessions"));
        let roster = Roster::default();
        let id = "ses_empty";
        let header = json!({"id":id,"location":{"directory":temp.path().join("old")}});
        source.create(header.as_object().unwrap().clone()).await.unwrap();
        let stage = temp.path().join("stage");
        files::private_folder(&stage).unwrap();
        let (packed, _) = blocking(|| read(&source, &roster, id, &[id.to_owned()], false, Some(&stage), u64::MAX)).unwrap();
        files::write_new(&stage.join("carry.json"), &serde_json::to_vec(&packed).unwrap()).unwrap();
        let checked = manifest(&stage, id).unwrap();
        blocking(|| place_now(
            &target, &roster, &BTreeMap::new(), &checked, &stage, &temp.path().join("keep"),
            &temp.path().join("new"), &BTreeMap::new(), &BTreeSet::new(), true, &kuvo_store::session_rules::Here::read(temp.path(), true),
        )).unwrap();
        let folder = target.folder(id).unwrap();
        assert!(target.message_page(id, None, 10, MessageOrder::OldestFirst).await.unwrap().unwrap().messages.is_empty());
        assert!(!folder.join("messages.json").exists());
        assert!(!folder.join(TRANSCRIPT).exists(), "a blank conversation needs no database");
        let row = json!({"id":"msg_first","type":"user","text":"Hello"});
        target.write_messages(id, vec![row.clone()]).await.unwrap();
        assert_eq!(target.message_page(id, None, 10, MessageOrder::OldestFirst).await.unwrap().unwrap().messages, [row]);
    }

    /// An earlier Kuvo asks the agent about any message with a start, and begins it again where the
    /// agent says no: one that was stopped moves without, and waits for the person there.
    #[tokio::test]
    async fn only_a_message_that_may_begin_again_moves_with_its_start() {
        let temp = tempfile::tempdir().unwrap();
        let source = SessionStore::new(temp.path().join("source"));
        let id = "ses_stopped";
        let header = json!({"id":id,"location":{"directory":temp.path()}});
        source.create(header.as_object().unwrap().clone()).await.unwrap();
        for (message, absent) in [("msg_retry", "retry"), ("msg_wait", "wait"), ("msg_carry", "carry")] {
            let input = serde_json::from_value(json!({
                "id":message,"text":"Ship it","files":[],"delivery":"steer","held":true,"startState":"handing",
                "starts":{"agent":"codex-cli","handed":[message],"ifAbsent":absent},
            })).unwrap();
            source.edit_line(id, move |line| (line.inputs.push(input), true)).await.unwrap().unwrap();
        }
        let stage = temp.path().join("stage");
        files::private_folder(&stage).unwrap();
        let roster = Roster::default();
        let (packed, _) = blocking(|| read(&source, &roster, id, &[id.to_owned()], false, Some(&stage), u64::MAX)).unwrap();
        assert_eq!(packed.sessions.len(), 1);
        let agent: Value = serde_json::from_slice(&fs::read(stage.join("sessions").join(id).join("agent.json")).unwrap()).unwrap();
        let moved = agent["inbox"].as_array().expect("the line moves");
        let starts: Vec<_> = moved.iter().map(|input| (input["id"].as_str().unwrap(), input["starts"].is_object())).collect();
        assert_eq!(starts, [("msg_retry", true), ("msg_wait", false), ("msg_carry", false)]);
        assert!(moved.iter().all(|input| input["startState"] == "handing"));
    }

    #[tokio::test]
    async fn a_moved_conversation_is_listed_only_once_its_messages_are_there() {
        let temp = tempfile::tempdir().unwrap();
        let source = SessionStore::new(temp.path().join("source"));
        let target = SessionStore::new(temp.path().join("target/agents/sessions"));
        let roster = Roster::default();
        let ids = vec!["ses_root".to_owned()];
        let header = json!({"id":ids[0],"time":{"created":21,"updated":21},"location":{"directory":temp.path().join("old")}});
        source.create(header.as_object().unwrap().clone()).await.unwrap();
        source
            .write_messages(&ids[0], vec![json!({"type":"user","id":"msg_1","text":"A request","time":{"created":2}})])
            .await
            .unwrap();
        let stage = temp.path().join("stage");
        files::private_folder(&stage).unwrap();
        let (packed, _) = blocking(|| read(&source, &roster, &ids[0], &ids, false, Some(&stage), u64::MAX)).unwrap();
        files::write_new(&stage.join("carry.json"), &serde_json::to_vec(&packed).unwrap()).unwrap();
        let checked = manifest(&stage, &ids[0]).unwrap();
        let here = kuvo_store::session_rules::Here::read(temp.path(), true);
        let place = |keep: &str| {
            blocking(|| {
                place_now(
                    &target, &roster, &BTreeMap::new(), &checked, &stage, &temp.path().join(keep),
                    &temp.path().join("new"), &BTreeMap::new(), &BTreeSet::new(), true, &here,
                )
            })
        };
        // Even without a header, files in an unclaimed directory are never ours to remove.
        let destination = target.folder(&ids[0]).unwrap();
        fs::create_dir_all(&destination).unwrap();
        let other = destination.join("another");
        fs::write(&other, "keep").unwrap();
        assert!(matches!(place("conflict"), Err(e) if e.kind() == ErrorKind::AlreadyExists));
        assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
        fs::remove_file(other).unwrap();
        fs::remove_dir(destination).unwrap();
        // Stopped at its messages: whoever lists the conversations then doesn't see it yet.
        let (messages, aside) = (stage.join("sessions/ses_root/messages.json"), temp.path().join("aside"));
        fs::rename(&messages, &aside).unwrap();
        assert!(place("stopped").is_err());
        assert!(target.listing().await.unwrap().is_empty());
        blocking(|| undo_now(&target, &temp.path().join("stopped"))).unwrap();
        // Whole, it's listed at when it was last used.
        fs::rename(&aside, &messages).unwrap();
        // (While an update is on trial, the release before may still need the array.)
        fs::create_dir_all(temp.path().join("target/run")).unwrap();
        fs::write(temp.path().join("target/run/previous"), "versions/before/bin").unwrap();
        place("whole").unwrap();
        let folder = target.folder(&ids[0]).unwrap();
        assert!(folder.join(TRANSCRIPT).exists() && folder.join("messages.json").exists());
        let listed = target.headers().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].fields["time"]["activity"], 2);
    }
}
