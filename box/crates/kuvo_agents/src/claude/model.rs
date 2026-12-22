use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Write},
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, SystemTime},
};

use futures_util::future::{BoxFuture, FutureExt, Shared};
use kuvo_os::process::{Spawn, Stdio};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;

use crate::catalog::{Model, Models, ModelsState, version_said};

use super::{program::Program, wire};

type Loading = Shared<BoxFuture<'static, Result<Models, Arc<io::Error>>>>;

struct Discovery {
    /// Claude has listed the models but is still measuring their context windows.
    listed: watch::Sender<Option<Models>>,
    cancel: CancellationToken,
    result: Loading,
}

impl Discovery {
    async fn stop(self) {
        self.cancel.cancel();
        let _ = self.result.await;
    }
}

#[derive(Clone)]
pub(super) struct Catalog {
    prefix: Arc<str>,
    cache: Arc<Mutex<Cache>>,
    lifecycle: Arc<Mutex<()>>,
    path: PathBuf,
    feed: Option<crate::feed::Feed>,
}

#[derive(Default)]
struct Cache {
    generation: u64,
    identity: Option<String>,
    initialized: bool,
    loading: Option<Discovery>,
    models: Option<Models>,
    /// An account can gain models without an update or a new sign-in. Check
    /// on demand, never on a timer or in the way of a turn.
    listed_at: Option<SystemTime>,
    /// Claude Code updated: ask again on the next picker refresh or turn.
    stale: bool,
    /// Why the last probe didn't list Claude's models, while no list is known.
    failure: Option<ModelsState>,
    /// How much each model holds, as Claude Code said: by its value (`default`, `opus`, or an id).
    heard: HashMap<String, u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    identity: Option<String>,
    models: Models,
    heard: HashMap<String, u64>,
}

impl Catalog {
    pub fn new(path: PathBuf, feed: Option<crate::feed::Feed>) -> io::Result<Self> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(io::Error::other)?;
        Ok(Self {
            prefix: hex::encode(bytes).into(),
            cache: Arc::default(),
            lifecycle: Arc::default(),
            path,
            feed,
        })
    }

    fn stamp(&self, mut models: Models, generation: u64) -> Models {
        models.generation = Some(format!("{}-{generation}", self.prefix));
        models
    }

    /// How much `model` holds, as the account's listed models say (none while they're a guess).
    pub async fn window(&self, model: &str) -> Option<u64> {
        let cache = self.cache.lock().await;
        cache
            .models
            .as_ref()?
            .models
            .iter()
            .find(|each| {
                !each.provisional
                    && (each.id == model || each.aliases.iter().any(|alias| alias == model))
            })?
            .context
    }

    /// How much `model` holds, as Claude Code said (its `/context` as the models were listed, or a
    /// turn's result since): by its value, or as the model a listed alias stands for.
    pub(crate) async fn heard_window(&self, model: &str) -> Option<u64> {
        let cache = self.cache.lock().await;
        cache.heard.get(model).copied().or_else(|| {
            let listed = cache.models.as_ref()?.models.iter();
            let named = listed
                .filter(|each| each.aliases.iter().any(|alias| alias == model))
                .map(|each| each.id.as_str())
                .next()
                .unwrap_or(model);
            cache.heard.get(named).copied()
        })
    }

    /// What Claude Code said `model` holds, as a turn ended.
    pub async fn note(&self, model: &str, size: u64) {
        if size > 0 {
            let mut cache = self.cache.lock().await;
            if cache.heard.insert(model.to_owned(), size) != Some(size) {
                self.save(&cache).await;
            }
        }
    }

    pub async fn clear(&self) {
        let _lifecycle = self.lifecycle.lock().await;
        let mut cache = self.cache.lock().await;
        let loading = cache.loading.take();
        if let Some(loading) = &loading {
            loading.cancel.cancel();
        }
        *cache = Cache {
            generation: cache.generation + 1,
            ..Cache::default()
        };
        let _ = tokio::fs::remove_file(&self.path).await;
        drop(cache);
        // A native probe owns a process in this account's folder. It must
        // exit before logout or removal can erase that account's credentials.
        if let Some(loading) = loading {
            loading.stop().await;
        }
    }

    /// A discovery process belongs to this resident, unlike a held conversation.
    /// Retire it before replacement without discarding a confirmed catalog.
    pub async fn stop_pending(&self) {
        let _lifecycle = self.lifecycle.lock().await;
        let mut cache = self.cache.lock().await;
        if let Some(discovery) = cache.loading.take() {
            cache.generation += 1;
            drop(cache);
            discovery.stop().await;
        }
    }

    /// Claude Code updated: keep the last known list for this account, and ask Claude Code again
    /// on the next picker refresh or turn. Stop any probe from the previous version first.
    pub async fn invalidate(&self) {
        let _lifecycle = self.lifecycle.lock().await;
        let mut cache = self.cache.lock().await;
        let loading = cache.loading.take();
        if let Some(loading) = &loading {
            loading.cancel.cancel();
        }
        cache.generation += 1;
        let generation = cache.generation;
        cache.failure = None;
        cache.stale = false;
        let kept = cache
            .models
            .take()
            .filter(|models| models.models.iter().any(|model| !model.provisional));
        match kept {
            Some(models) => {
                cache.models = Some(self.stamp(models, generation));
                cache.stale = true;
            }
            None => {
                cache.models = None;
            }
        }
        drop(cache);
        if let Some(loading) = loading {
            loading.stop().await;
        }
    }

    /// A turn on the listed alias `asked` ran on `real`, as Claude Code said. The alias had moved
    /// on since it was listed: it's named after the model it stands for now. An exact model keeps
    /// its own name, and a turn that fell back to another family says nothing about the alias.
    pub async fn ran(&self, asked: &str, real: &str) {
        let Some(now) = resolved_name(real) else { return };
        let Some((family, version)) = now.split_once(' ') else { return };
        let mut cache = self.cache.lock().await;
        let Some(entry) = cache.models.as_mut().and_then(|models| {
            models.models.iter_mut().find(|each| {
                !each.provisional && (each.id == asked || each.aliases.iter().any(|alias| alias == asked))
            })
        }) else {
            return;
        };
        let was = version_said(&entry.name);
        let same_family = entry.name.split_whitespace().next()
            .is_some_and(|word| word.eq_ignore_ascii_case(family));
        if entry.id.starts_with("claude-") || !same_family || was.is_empty() || was == version {
            return;
        }
        entry.name = entry.name.replacen(was, version, 1);
        self.save(&cache).await;
        if let Some(feed) = &self.feed {
            feed.emit("model.updated", json!({"program":"claude"}));
        }
    }

    async fn save(&self, cache: &Cache) {
        let Some(models) = cache.models.clone() else {
            return;
        };
        let Ok(bytes) = serde_json::to_vec(&Saved {
            identity: cache.identity.clone(),
            models,
            heard: cache.heard.clone(),
        }) else {
            return;
        };
        let path = self.path.clone();
        // The file's time is when Claude Code listed these, not when a turn added a fact to them.
        let listed_at = cache.listed_at;
        let _ = tokio::task::spawn_blocking(move || {
            kuvo_store::files::write_atomic(&path, &bytes)?;
            match listed_at {
                Some(at) => std::fs::File::options().write(true).open(&path)?.set_modified(at),
                None => Ok(()),
            }
        })
        .await;
    }

    async fn prepare(&self, program: &Program) {
        let identity = program.sign_in_mark().await;
        let mut cache = self.cache.lock().await;
        if cache.initialized && cache.identity == identity {
            return;
        }
        let loading = cache.loading.take();
        if let Some(loading) = &loading {
            loading.cancel.cancel();
        }
        *cache = Cache {
            generation: cache.generation + 1,
            identity: identity.clone(),
            initialized: true,
            ..Cache::default()
        };
        if let Ok(bytes) = tokio::fs::read(&self.path).await
            && let Ok(saved) = serde_json::from_slice::<Saved>(&bytes)
            && saved.identity == identity
        {
            cache.models = Some(self.stamp(saved.models, cache.generation));
            cache.listed_at = tokio::fs::metadata(&self.path)
                .await
                .ok()
                .and_then(|meta| meta.modified().ok());
            cache.heard = saved.heard;
        }
        drop(cache);
        if let Some(loading) = loading {
            loading.stop().await;
        }
    }

    /// Asks Claude Code for its models now, however lately it listed them. It answers with the
    /// list; the context windows it still measures reach the kept list by themselves. The kept
    /// list stays as it was where Claude Code doesn't answer.
    pub async fn ask(&self, program: Program) -> io::Result<Models> {
        let (generation, mut listed, result) = loop {
            let earlier = {
                let _lifecycle = self.lifecycle.lock().await;
                self.prepare(&program).await;
                let mut cache = self.cache.lock().await;
                let generation = cache.generation;
                let asking = self.probe(&mut cache, program.clone());
                if asking.listed.borrow().is_none() {
                    break (generation, asking.listed.subscribe(), asking.result.clone());
                }
                asking.result.clone()
            };
            // It listed them before this question and still measures them: asked again after.
            let _ = earlier.await;
        };
        let early = async { listed.wait_for(Option::is_some).await.ok().and_then(|models| models.clone()) };
        let mut models = tokio::select! {
            Some(models) = early => models,
            answer = result => answer.map_err(|error| io::Error::new(error.kind(), error))?,
        };
        if self.cache.lock().await.generation != generation {
            return Err(io::Error::other("Claude's sign-in changed while listing models."));
        }
        models.listed_at = millis(SystemTime::now());
        Ok(models)
    }

    pub async fn read(&self, program: Program, refresh: bool) -> io::Result<Models> {
        let _lifecycle = self.lifecycle.lock().await;
        self.prepare(&program).await;
        let mut cache = self.cache.lock().await;
        if refresh {
            // Start or join the probe, then report its current state immediately.
            self.start_discovery(&mut cache, program);
        }
        if let Some(listed) = cache.loading.as_ref().and_then(|loading| loading.listed.borrow().clone()) {
            return Ok(Models { listed_at: millis(SystemTime::now()), ..listed });
        }
        if let Some(models) = &cache.models {
            return Ok(Models { listed_at: cache.listed_at.and_then(millis), ..models.clone() });
        }
        let state = if cache.loading.is_some() {
            ModelsState::Reading
        } else {
            cache.failure.unwrap_or(ModelsState::NotRead)
        };
        Ok(self.stamp(fallback(state), cache.generation))
    }

    /// Start catalog discovery under the current sign-in generation, without waiting for Claude's
    /// model/window probe. Signing in must release its credential gate once credentials settle.
    pub async fn discover(&self, program: Program) {
        let _lifecycle = self.lifecycle.lock().await;
        self.prepare(&program).await;
        let mut cache = self.cache.lock().await;
        self.start_discovery(&mut cache, program);
    }

    fn start_discovery(&self, cache: &mut Cache, program: Program) {
        let recent = cache.listed_at
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age < Duration::from_secs(60 * 60));
        if cache.models.is_none() || cache.stale || !recent {
            self.probe(cache, program);
        }
    }

    /// A turn needs the context windows too, so it waits for the entire probe.
    pub async fn refresh(&self, program: Program) -> io::Result<Models> {
        let (generation, loading) = {
            let _lifecycle = self.lifecycle.lock().await;
            self.prepare(&program).await;
            let mut cache = self.cache.lock().await;
            if let Some(models) = &cache.models && !cache.stale {
                return Ok(models.clone());
            }
            (cache.generation, self.probe(&mut cache, program).result.clone())
        };
        let answer = loading.await;
        if self.cache.lock().await.generation == generation {
            return answer.map_err(|error| io::Error::new(error.kind(), error));
        }
        // The sign-in changed while this probe ran. It belongs to that old turn.
        Err(io::Error::other(
            "Claude's sign-in changed while listing models.",
        ))
    }

    // Called on the probe thread after initialize. The picker can use this list
    // while each model's context window still takes up to two more round trips.
    fn listed(&self, generation: u64, list: &[Info]) -> io::Result<()> {
        let models = named_models(list, None);
        let mut cache = self.cache.blocking_lock();
        if cache.generation != generation {
            return Err(cancelled());
        }
        let loading = cache.loading.as_mut().ok_or_else(cancelled)?;
        loading.listed.send_replace(Some(self.stamp(models, generation)));
        if let Some(feed) = &self.feed {
            feed.emit("model.updated", json!({"program":"claude"}));
        }
        Ok(())
    }

    fn probe<'a>(&self, cache: &'a mut Cache, program: Program) -> &'a Discovery {
        let generation = cache.generation;
        cache.loading.get_or_insert_with(|| {
            let cancel = CancellationToken::new();
            let guard = cancel.clone();
            let catalog = self.clone();
            let task = async move {
                let result = load(program, guard, catalog.clone(), generation).await.map_err(Arc::new);
                let mut cache = catalog.cache.lock().await;
                if generation == cache.generation {
                    cache.loading = None;
                    cache.failure = None;
                    match &result {
                        Ok((models, heard)) => {
                            cache.stale = false;
                            cache.listed_at = Some(SystemTime::now());
                            cache.models = Some(catalog.stamp(models.clone(), generation));
                            cache.heard.extend(heard.iter().map(|(k, v)| (k.clone(), *v)));
                            catalog.save(&cache).await;
                            if let Some(feed) = &catalog.feed {
                                feed.emit("model.updated", json!({"program":"claude"}));
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => {
                            eprintln!("Could not read Claude Code's models: {error}");
                            if cache.models.is_none() {
                                cache.failure = Some(match error.kind() {
                                    io::ErrorKind::TimedOut => ModelsState::TimedOut,
                                    _ => ModelsState::Unreadable,
                                });
                            }
                            if let Some(feed) = &catalog.feed {
                                feed.emit("model.updated", json!({"program":"claude"}));
                            }
                        }
                    }
                }
                result.map(|(models, _)| catalog.stamp(models, generation))
            }.boxed().shared();
            tokio::spawn(task.clone());
            Discovery { listed: watch::channel(None).0, cancel, result: task }
        })
    }
}

/// The account's models, and how much each holds as Claude Code said.
async fn load(
    program: Program,
    cancel: CancellationToken,
    catalog: Catalog,
    generation: u64,
) -> io::Result<(Models, HashMap<String, u64>)> {
    tokio::select! {
        () = cancel.cancelled() => return Err(cancelled()),
        () = kuvo_os::process::wait_for_background_memory() => {},
    }
    let (list, windows) = tokio::task::spawn_blocking(move || {
        ask_native(program, true, Some(cancel), |asking| {
            let list = asking.models()?;
            catalog.listed(generation, &list)?;
            let windows = asking.windows(&list);
            Ok((list, windows))
        })
    }).await??;
    Ok((named_models(&list, Some(&windows)), windows))
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Claude's model probe was cancelled.")
}

/// A plan read asks Claude itself; it never extracts the Mac's OAuth token.
pub(super) async fn usage(
    program: Program,
    login: Option<String>,
    identity: String,
) -> io::Result<Value> {
    kuvo_os::process::wait_for_background_memory().await;
    tokio::task::spawn_blocking(move || {
        ask_native(program, false, None, |asking| {
            let wire::ReplyBody::Success { response, .. } = asking.ask(
                "usage-init",
                json!({"subtype":"initialize"}),
                Duration::from_secs(20),
            )?
            else {
                return Err(io::Error::other(
                    "Claude Code didn't initialize for its plan reading.",
                ));
            };
            // The CLI can initialize with another logged-in account if its
            // saved OAuth profile lags a sign-in change. Reject disagreement
            // whenever this version of the CLI supplies account metadata.
            let account = &response["account"];
            let (uuid, organization) = identity
                .strip_prefix("anthropic:")
                .and_then(|raw| raw.split_once('|'))
                .unwrap_or_default();
            let mismatch = |reported: &Value, expected: &str| {
                !expected.is_empty()
                    && reported.as_str().is_some_and(|raw| {
                        !raw.trim().is_empty() && !raw.trim().eq_ignore_ascii_case(expected)
                    })
            };
            if mismatch(&account["accountUuid"], uuid)
                || mismatch(&account["organizationUuid"], organization)
                || login
                    .as_deref()
                    .is_some_and(|email| mismatch(&account["email"], email))
            {
                return Err(io::Error::other(
                    "Claude Code initialized with a different account.",
                ));
            }
            match asking.ask(
                "usage",
                json!({"subtype":"get_usage","skip_behaviors":true}),
                Duration::from_secs(20),
            )? {
                wire::ReplyBody::Success { response, .. } => Ok(response),
                _ => Err(io::Error::other("Claude Code couldn't say its plan usage.")),
            }
        })
    })
    .await?
}
fn ask_native<T>(
    program: Program,
    legacy: bool,
    cancel: Option<CancellationToken>,
    call: impl FnOnce(&mut Asking) -> io::Result<T>,
) -> io::Result<T> {
    if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
        return Err(cancelled());
    }
    // COMPAT(2027-03-11): Use the older Console environment when probing its sign-in. Goes when supported upgrades, restores and rollbacks no longer need the old records.
    let mut env = program.environment(legacy);
    if !legacy {
        env.insert("DISABLE_AUTOUPDATER".into(), "1".into());
    }
    let executable = program
        .executable(&env)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Claude Code isn't installed."))?;
    // A file rather than JSON on the command line: a Claude Code installed as a `.cmd` script
    // can't be given quotes.
    let settings = program.scratch().join("claude/catalog-settings.json");
    kuvo_store::files::write_atomic(&settings, br#"{"disableAllHooks":true}"#)?;
    let mut spawn = Spawn::new(executable.path(), env);
    spawn.priority = kuvo_os::process::Priority::Background;
    spawn.executable = executable;
    spawn.cwd = Some(program.home.run());
    spawn.stdin = Stdio::Pipe;
    spawn.stdout = Stdio::Pipe;
    spawn.args = [
        "--output-format",
        "stream-json",
        "--verbose",
        "--input-format",
        "stream-json",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--settings",
    ]
    .into_iter()
    .map(Into::into)
    .chain([settings.into_os_string()])
    .collect();
    let mut child = spawn.spawn()?;
    let stdin = child.stdin.take().expect("requested stdin");
    let stdout = child.stdout.take().expect("requested stdout");
    let (send, replies) = mpsc::sync_channel(16);
    let wake = cancel.as_ref().map(|cancel| (cancel.clone(), send.clone()));
    let reader = thread::Builder::new()
        .name("claude-models".into())
        .spawn(move || {
            read_replies(BufReader::new(stdout), &send);
            // The cancellation notifier may still own a sender after the CLI
            // exits, so EOF must wake the requesting thread explicitly.
            let _ = send.send(ProbeEvent::Ended);
        })?;
    let wake = wake.map(|(cancel, send)| {
        tokio::spawn(async move {
            cancel.cancelled().await;
            // If the channel is full, the pending reply already wakes the reader;
            // it checks the cancellation token before taking another reply.
            let _ = send.try_send(ProbeEvent::Cancelled);
        })
    });
    let mut asking = Asking { stdin, replies, cancel };
    let result = call(&mut asking);
    if let Some(wake) = wake { wake.abort(); }
    drop(asking);
    child.stop(Duration::from_secs(1), |_| {})?;
    let _ = reader.join();
    result
}

enum ProbeEvent {
    Reply(String, wire::ReplyBody),
    Cancelled,
    Ended,
}

/// The probe's requests to its Claude Code, each with its answer.
struct Asking {
    stdin: std::io::PipeWriter,
    replies: mpsc::Receiver<ProbeEvent>,
    cancel: Option<CancellationToken>,
}

impl Asking {
    fn ask(&mut self, id: &str, request: Value, within: Duration) -> io::Result<wire::ReplyBody> {
        if self.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(cancelled());
        }
        writeln!(self.stdin, "{}", wire::control_request(id, request))?;
        let deadline = std::time::Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if self.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
                return Err(cancelled());
            }
            match self.replies.recv_timeout(left) {
                Ok(ProbeEvent::Reply(answered, body)) if answered == id => return Ok(body),
                Ok(ProbeEvent::Reply(..)) => {}
                Ok(ProbeEvent::Cancelled) => return Err(cancelled()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Claude Code didn't answer in time.",
                    ));
                }
                Ok(ProbeEvent::Ended) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other(
                        "Claude Code stopped before listing its models.",
                    ));
                }
            }
        }
    }

    fn models(&mut self) -> io::Result<Vec<Info>> {
        let wire::ReplyBody::Success { response, .. } = self.ask(
            "catalog",
            json!({"subtype":"initialize"}),
            Duration::from_secs(30),
        )?
        else {
            return Err(io::Error::other("Claude Code refused to list its models."));
        };
        let list = parse_models(&response)?;
        Ok(list)
    }

    /// Each model's window, once per model (its aliases share it); none past one it can't say.
    fn windows(&mut self, list: &[Info]) -> HashMap<String, u64> {
        let within = Duration::from_secs(5);
        let mut said: HashMap<String, u64> = HashMap::new();
        let mut windows = HashMap::new();
        for (index, info) in list.iter().enumerate() {
            let key = info
                .resolved_model
                .clone()
                .unwrap_or_else(|| info.value.clone());
            let window = match said.get(&key) {
                Some(window) => *window,
                None => {
                    let chosen = self.ask(
                        &format!("model-{index}"),
                        json!({"subtype":"set_model","model":info.value}),
                        within,
                    );
                    if !matches!(chosen, Ok(wire::ReplyBody::Success { .. })) {
                        return windows;
                    }
                    let Ok(wire::ReplyBody::Success { response, .. }) = self.ask(
                        &format!("context-{index}"),
                        json!({"subtype":"get_context_usage","detail":"summary"}),
                        within,
                    ) else {
                        return windows;
                    };
                    let Some(window) = response["maxTokens"].as_u64().filter(|window| *window > 0)
                    else {
                        return windows;
                    };
                    said.insert(key, window);
                    window
                }
            };
            windows.insert(info.value.clone(), window);
        }
        windows
    }
}

/// Each control response Claude Code writes, until it stops (a catalog is short: an unbounded
/// stream from a broken CLI isn't taken).
fn read_replies(stdout: impl BufRead, send: &mpsc::SyncSender<ProbeEvent>) {
    let mut stdout = stdout.take(8_000_001);
    let mut line = String::new();
    loop {
        line.clear();
        if !matches!(stdout.read_line(&mut line), Ok(read) if read > 0) || !line.ends_with('\n') {
            return;
        }
        if let Ok(wire::Frame::ControlResponse { response }) =
            serde_json::from_str::<wire::Frame>(&line)
            && send.send(ProbeEvent::Reply(response.request_id, response.body)).is_err()
        {
            return;
        }
    }
}

/// Claude Code's models from its catalog answer, as this version's fields name them. Unknown
/// fields are ignored and optional ones (a model without effort levels, or with them omitted or
/// null) don't discard the whole list.
fn parse_models(response: &Value) -> io::Result<Vec<Info>> {
    let list: Vec<Info> =
        serde_json::from_value(response.get("models").cloned().unwrap_or(Value::Null))
            .map_err(|_| io::Error::other("Claude Code didn’t list its models."))?;
    if list.is_empty() {
        return Err(io::Error::other("Claude Code didn’t list its models."));
    }
    Ok(list)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    value: String,
    #[serde(default)]
    display_name: String,
    resolved_model: Option<String>,
    description: Option<String>,
    #[serde(default, deserialize_with = "effort_levels")]
    supported_effort_levels: Vec<String>,
}

/// Its effort levels: a list, or none when this Claude Code omits the field or sends null.
fn effort_levels<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

impl Info {
    fn described_name(&self) -> Option<&str> {
        let name = self.description.as_deref()?.split(" · ").next()?.trim();
        ["opus", "sonnet", "haiku", "fable", "claude"]
            .into_iter()
            .any(|family| name.to_ascii_lowercase().starts_with(family))
            .then_some(name)
    }

    fn name(&self) -> &str {
        self.described_name().unwrap_or_else(|| {
            if self.display_name.is_empty() {
                &self.value
            } else {
                &self.display_name
            }
        })
    }

    /// How much it holds: as Claude Code said, or as its list says (a million where it says 1M).
    fn window(&self, windows: &HashMap<String, u64>) -> u64 {
        windows.get(&self.value).copied().unwrap_or_else(|| {
            if self
                .description
                .as_deref()
                .is_some_and(|text| text.to_lowercase().contains("1m"))
            {
                1_000_000
            } else {
                200_000
            }
        })
    }

    fn stands_for(&self, other: &Self) -> bool {
        match (&self.resolved_model, &other.resolved_model) {
            (Some(a), Some(b)) => a == b,
            _ => self.name() == other.name(),
        }
    }

    /// Keep the agent's display text, including variant labels. Some versions give
    /// only a family name there and put the version in resolvedModel.
    fn listed_name(&self) -> String {
        if self.value == "default" && self.described_name().is_none() {
            return self.resolved_name().unwrap_or_else(|| "Claude Code's recommended model".into());
        }
        let name = self.name();
        if let Some(resolved) = self.resolved_name()
            && let Some((family, version)) = resolved.split_once(' ')
            && name.eq_ignore_ascii_case(family)
            && version.starts_with(|c: char| c.is_ascii_digit())
        {
            return resolved;
        }
        name.to_owned()
    }

    fn resolved_name(&self) -> Option<String> {
        resolved_name(self.resolved_model.as_deref()?)
    }
}

/// The name of the model an exact id stands for: `claude-opus-5-6` is "Opus 5.6".
fn resolved_name(native: &str) -> Option<String> {
    let mut parts = native
        .strip_prefix("claude-")
        .unwrap_or(native)
        .split('-')
        .filter(|part| {
            !part.is_empty()
                && (part.bytes().all(|b| b.is_ascii_alphabetic())
                    || part.len() <= 2 && part.bytes().all(|b| b.is_ascii_digit()))
        });
    let maker = parts.next()?;
    let family = maker[..1].to_ascii_uppercase() + &maker[1..];
    let version = parts.collect::<Vec<_>>().join(".");
    Some(if version.is_empty() {
        family
    } else {
        format!("{family} {version}")
    })
}

fn millis(at: SystemTime) -> Option<u64> {
    u64::try_from(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis()).ok()
}

fn named_models(list: &[Info], windows: Option<&HashMap<String, u64>>) -> Models {
    let default = list.iter().position(|info| info.value == "default");
    let equivalent = default.and_then(|standing| {
        list.iter()
            .enumerate()
            .position(|(index, info)| index != standing && list[standing].stands_for(info))
    });
    let mut models: Vec<_> = list
        .iter()
        .enumerate()
        .filter_map(|(index, info)| {
            if Some(index) == default {
                if equivalent.is_some() {
                    return None;
                }
                let concrete = info.resolved_model.is_some();
                let context = windows.map(|windows| info.window(windows));
                return Some((
                    index,
                    model(
                        info.resolved_model.as_ref().unwrap_or(&info.value).clone(),
                        info.listed_name(),
                        info.supported_effort_levels.clone(),
                        concrete,
                        false,
                    )
                    .holding(context),
                ));
            }
            let place = default
                .filter(|_| Some(index) == equivalent)
                .unwrap_or(index);
            let name = info.listed_name();
            let context = windows.map(|windows| info.window(windows));
            Some((
                place,
                model(
                    info.value.clone(),
                    name,
                    info.supported_effort_levels.clone(),
                    Some(index) == equivalent,
                    false,
                )
                .holding(context),
            ))
        })
        .collect();
    models.sort_by_key(|(index, _)| *index);
    Models {
        complete: true,
        models: models.into_iter().map(|(_, model)| model).collect(),
        ..Models::default()
    }
}

fn model(
    id: String,
    name: String,
    efforts: Vec<String>,
    default: bool,
    provisional: bool,
) -> Model {
    Model {
        id,
        name,
        efforts,
        default_effort: None,
        aliases: if default {
            vec!["default".into()]
        } else {
            Vec::new()
        },
        speeds: Vec::new(),
        hidden: false,
        retiring: false,
        provisional,
        context: None,
    }
}

trait Holding {
    fn holding(self, context: Option<u64>) -> Self;
}

impl Holding for Model {
    fn holding(mut self, context: Option<u64>) -> Self {
        self.context = context;
        self
    }
}

/// Claude Code's usual aliases before it has listed this account's models (and when its answer
/// can't be read). Not a finished list: the state says why, and each name is the plain model.
fn fallback(state: ModelsState) -> Models {
    let models = [
        (
            "opus",
            "Opus",
            &["low", "medium", "high", "xhigh", "max"][..],
        ),
        ("sonnet", "Sonnet", &["low", "medium", "high", "max"][..]),
        ("haiku", "Haiku", &[][..]),
    ]
    .into_iter()
    .map(|(id, name, efforts)| {
        model(
            id.into(),
            name.into(),
            efforts.iter().map(|effort| (*effort).into()).collect(),
            id == "opus",
            true,
        )
    })
    .collect();
    Models {
        models,
        state: Some(state),
        ..Models::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Claude Code 2.1.348's real `initialize` catalog answer (models kept exact; account and
    /// inline command list redacted). It includes a model without `supportedEffortLevels`.
    const RECORDED_2_1_348: &str =
        include_str!("../../tests/fixtures/claude-models-2.1.348.jsonl");

    #[test]
    fn claude_models_from_recorded_output_are_listed_without_fallback() {
        let (send, replies) = mpsc::sync_channel(4);
        read_replies(Cursor::new(RECORDED_2_1_348), &send);
        let event = replies
            .try_recv()
            .expect("the recorded control response is read");
        let ProbeEvent::Reply(id, body) = event else {
            panic!("expected a reply");
        };
        assert_eq!(id, "catalog");
        let wire::ReplyBody::Success { response, .. } = body else {
            panic!("expected a successful catalog answer");
        };
        let list = parse_models(&response).expect("Claude Code's recorded list parses");
        assert_eq!(list.len(), 14);
        let haiku_45 = list
            .iter()
            .find(|info| info.value == "claude-haiku-4-5-20251001")
            .expect("the model without effort levels is listed");
        assert!(haiku_45.supported_effort_levels.is_empty());

        let models = named_models(&list, None);
        assert!(models.complete && models.state.is_none());
        let ids: Vec<&str> = models.models.iter().map(|model| model.id.as_str()).collect();
        assert!(ids.contains(&"opus") && ids.contains(&"fable") && ids.contains(&"sonnet") && ids.contains(&"haiku"));
        assert!(ids.contains(&"claude-haiku-4-5-20251001"));
        let default = models.models.iter().find(|model| model.id == "opus").unwrap();
        assert_eq!(default.aliases, ["default"]);
        assert!(models.models.iter().all(|model| !model.name.contains("fallback")));
    }

    #[test]
    fn claude_model_effort_levels_may_be_null_or_missing() {
        let list: Vec<Info> = serde_json::from_value(json!([
            {"value":"opus","displayName":"Opus","supportedEffortLevels":null},
            {"value":"haiku","displayName":"Haiku"}
        ]))
        .expect("null and missing effort levels don't discard Claude's list");
        assert_eq!(list.len(), 2);
        assert!(list.iter().all(|info| info.supported_effort_levels.is_empty()));
    }

    #[test]
    fn claude_fallback_models_have_plain_names_and_a_state() {
        let models = fallback(ModelsState::Unreadable);
        assert_eq!(models.state, Some(ModelsState::Unreadable));
        assert!(!models.complete);
        let ids: Vec<&str> = models.models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["opus", "sonnet", "haiku"]);
        let names: Vec<&str> = models.models.iter().map(|model| model.name.as_str()).collect();
        assert_eq!(names, ["Opus", "Sonnet", "Haiku"]);
        assert!(models.models.iter().all(|model| model.provisional && !model.name.contains("fallback")));
        assert_eq!(models.models[0].aliases, ["default"]);
    }

    #[tokio::test]
    async fn claude_model_update_keeps_the_last_known_list_and_asks_again() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = Catalog::new(dir.path().join("catalog.json"), None).unwrap();
        {
            let mut cache = catalog.cache.lock().await;
            cache.initialized = true;
            cache.identity = Some("account".into());
            cache.generation = 2;
            cache.models = Some(catalog.stamp(
                Models {
                    complete: true,
                    models: vec![model("opus".into(), "Opus 5.5".into(), vec!["high".into()], true, false)],
                    ..Models::default()
                },
                2,
            ));
        }
        catalog.invalidate().await;
        let cache = catalog.cache.lock().await;
        assert!(cache.stale, "the next turn asks Claude Code again");
        assert_eq!(cache.generation, 3);
        let kept = cache.models.as_ref().expect("the last known list is kept");
        assert_eq!(kept.models.len(), 1);
        assert_eq!(kept.models[0].id, "opus");
        assert_eq!(kept.models[0].name, "Opus 5.5");
        assert!(kept.state.is_none());
    }

    async fn listing(dir: &std::path::Path, id: &str, name: &str) -> Catalog {
        let catalog = Catalog::new(dir.join("catalog.json"), None).unwrap();
        let mut cache = catalog.cache.lock().await;
        cache.initialized = true;
        cache.listed_at = Some(SystemTime::now() - Duration::from_secs(7200));
        cache.models = Some(catalog.stamp(
            Models { complete: true, models: vec![model(id.into(), name.into(), Vec::new(), true, false)], ..Models::default() }, 0,
        ));
        drop(cache);
        catalog
    }

    async fn name(catalog: &Catalog) -> String {
        catalog.cache.lock().await.models.as_ref().unwrap().models[0].name.clone()
    }

    #[tokio::test]
    async fn an_alias_is_named_after_the_model_its_turn_ran_on() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = listing(dir.path(), "opus", "Opus 5.5 (1M context)").await;
        catalog.ran("opus", "claude-opus-5-5").await;
        assert_eq!(name(&catalog).await, "Opus 5.5 (1M context)");
        catalog.ran("opus", "claude-sonnet-5-6").await;
        assert_eq!(name(&catalog).await, "Opus 5.5 (1M context)", "a fallback isn't what the alias stands for");
        catalog.ran("default", "claude-opus-5-6-20261215").await;
        assert_eq!(name(&catalog).await, "Opus 5.6 (1M context)");

        let exact = listing(dir.path(), "claude-opus-5-5", "Opus 5.5").await;
        exact.ran("claude-opus-5-5", "claude-opus-5-6").await;
        assert_eq!(name(&exact).await, "Opus 5.5");
    }

    #[tokio::test]
    async fn a_fact_from_a_turn_doesnt_make_the_list_look_newly_checked() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = listing(dir.path(), "opus", "Opus 5.5").await;
        catalog.note("opus", 200_000).await;
        let listed = crate::catalog::listed_at(&dir.path().join("catalog.json")).unwrap();
        let age = kuvo_store::now_ms_u64() - listed;
        assert!(age >= 7_000_000, "the list says it was checked {age} ms ago");
    }
}
