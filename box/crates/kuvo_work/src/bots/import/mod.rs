//! A deliberate import: one in-memory preview, then a background run kept by the box.
mod memories;
mod read;
mod reminders;
mod run;
mod schedules;
pub(super) mod words;
use super::{
    Bots,
    here::BotHere,
    job::{Job, job_of},
    make::{Setup, new_id},
};
use crate::wakes::changes;
use kuvo_store::wakes::{WAKE_LIMIT, Wake, from_files};
use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_bot_import_sources as sources, post_kuvo_bot_import_apply as apply,
    post_kuvo_bot_import_preview as preview,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_services::{
    config::{SERVERS, SettingsChanged, SettingsRead, map_value_at},
    skills::store::{SkillPackage, SkillStore},
};
use kuvo_store::skills::BOT_SKILLS;
use read::Source;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const LINK: &str = "import-link.json";
const MEMORY: &str = "memory/kuvo-import.md";
const MEMORY_LINK: &str = "\nImported notes: read memory/kuvo-import.md for the memories brought over from your previous bot.\n";
#[derive(Clone, Copy, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum State {
    Ready,
    Skipped,
}
#[derive(Clone)]
enum Content {
    Persona(String),
    Memory(String),
    /// An unnamed entry in a source list, distinct from a file with its own name.
    Note(Source, String),
    Skill(SkillPackage),
    Wake(schedules::Routine),
    Mcp(Value),
    /// A past chat that comes over as a conversation: its id at the source, and each message
    /// (whether it's the person's, its words, when).
    Chat {
        id: String,
        messages: Vec<(bool, String, i64)>,
    },
    None,
}
#[derive(Clone)]
struct Item {
    id: String,
    kind: String,
    name: String,
    state: State,
    reason: String,
    content: Content,
    /// The bot it was brought over as has it already.
    have: bool,
}
#[derive(Clone)]
struct BotPlan {
    key: String,
    name: String,
    items: Vec<Item>,
    existing: Option<String>,
    wake_changes: schedules::Changes,
    /// Its key on the wire: unique across the sources of one preview.
    wire: String,
    /// Its face/color/shape, decided at preview and used when made so the face never changes.
    look: Value,
}
struct Plan {
    source: Source,
    identity: String,
    source_path: PathBuf,
    bots: Vec<BotPlan>,
}
impl BotPlan {
    fn new(key: &str, name: &str) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            items: vec![],
            existing: None,
            wake_changes: schedules::Changes::default(),
            wire: String::new(),
            look: Value::Null,
        }
    }
    fn add(&mut self, kind: &str, name: &str, state: State, reason: &str, content: Content) {
        self.items.push(Item {
            id: format!("item-{}", self.items.len()),
            kind: kind.into(),
            name: name.into(),
            state,
            reason: reason.into(),
            content,
            have: false,
        })
    }
    fn skip(&mut self, kind: &str, name: &str, reason: &str) {
        self.add(kind, name, State::Skipped, reason, Content::None)
    }
    /// What comes over that the bot hasn't: all of a new bot's ready items.
    fn missing(&self) -> impl Iterator<Item = &Item> {
        self.items
            .iter()
            .filter(|i| i.state == State::Ready && !i.have)
    }
    fn standing(&self) -> words::Standing {
        match (&self.existing, self.missing().next()) {
            (None, _) => words::Standing::New,
            (Some(_), Some(_)) => words::Standing::Update,
            (Some(_), None) => words::Standing::UpToDate,
        }
    }
    fn said(&self) -> Value {
        let standing = self.standing();
        let mut v = json!({
            "key": self.wire,
            "name": self.name,
            "items": self.items.iter().map(words::item).collect::<Vec<_>>(),
            "state": standing,
            "selected": standing != words::Standing::UpToDate && !self.wake_changes.review_time,
            "chips": words::chips(self, standing),
        });
        if self.look.is_object() {
            v["look"] = self.look.clone();
        }
        if let Some(note) = words::note(self, standing) {
            v["note"] = json!(note);
        }
        if let Some(id) = &self.existing {
            v["existingBot"] = json!(id);
            v["badge"] = json!(words::ALREADY);
        }
        if standing == words::Standing::UpToDate {
            v["status"] = json!(words::UP_TO_DATE);
        }
        v
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Link {
    identity: String,
    skills: Vec<String>,
    wakes: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    wake_stamps: BTreeMap<String, schedules::Stamp>,
    integrations: BTreeMap<String, String>,
    /// The past chats brought over as conversations, by their id at the source.
    #[serde(default)]
    chats: Vec<String>,
    /// The digests of the persona brought over, as the source had it: one changed in Kuvo since
    /// is the person's, not something new from the source.
    #[serde(default)]
    personas: Vec<String>,
}
fn text_digest(t: &str) -> String {
    format!("{:x}", Sha256::digest(t.trim().as_bytes()))
}
/// A bot's key in a preview: its source and the start of its key at the source (by characters:
/// a key can be in any script).
fn wire(source: Source, key: &str) -> String {
    let source = serde_json::to_value(source).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
    format!("{source}-{}", key.chars().take(16).collect::<String>())
}
fn identity(source: Source, path: &str, key: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(source, path, key)).expect("JSON"))
    )
}
fn link(folder: &Path) -> Option<Link> {
    if !folder.symlink_metadata().ok()?.is_dir()
        || !folder.join(LINK).symlink_metadata().ok()?.is_file()
    {
        return None;
    }
    let l: Link = serde_json::from_slice(&fs::read(folder.join(LINK)).ok()?).ok()?;
    let valid = l.identity.len() == 64
        && l.identity.bytes().all(|b| b.is_ascii_hexdigit())
        && l.skills
            .iter()
            .all(|n| kuvo_services::skills::names::is_item_id(n))
        && l.wakes
            .iter()
            .all(|n| n.len() <= 32 && crate::wakes::folder::letters(n))
        && l.chats.iter().all(|n| {
            !n.is_empty()
                && n.len() <= 128
                && n.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        && l.integrations.iter().all(|(n, digest)| {
            digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit())
                && n.starts_with(&format!("import-{}-", &l.identity[..16]))
                && n.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    valid.then_some(l)
}
fn find(bots: &Bots, id: &str) -> Option<String> {
    crate::wakes::folder::names(bots.bots_folder())
        .into_iter()
        .find(|bot| {
            BotHere::read(bots.bots_folder(), bot).is_some()
                && link(&bots.bots_folder().join(bot)).is_some_and(|l| l.identity == id)
        })
}
/// An integration's name in the settings, as this import writes it.
fn integration_name(id: &str, item: &Item) -> String {
    let title: String = item
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(50)
        .collect();
    let suffix = format!("{:x}", Sha256::digest(item.name.as_bytes()));
    format!(
        "import-{}-{}-{}",
        &id[..16],
        if title.is_empty() { &item.id } else { &title },
        &suffix[..8]
    )
}
/// Marks what the bot it was brought over as (`existing`) has already: the same persona and
/// memories, its skills, wake-ups, integrations and chats from that source.
fn mark_have(bots: &Bots, bot: &mut BotPlan, existing: &str, id: &str) -> Result<(), String> {
    let Some(here) = BotHere::read(bots.bots_folder(), existing) else {
        return Ok(());
    };
    let Some(linked) = link(&here.folder) else {
        return Ok(());
    };
    let details = job_of(&here, false).details;
    let memory = memories::read(&here.folder)?;
    let notes = memories::Notes::new(&memory, bot);
    let wakes: Vec<Wake> = bots.wakes().places().read_of(existing, |tables| tables.wakes(existing))
        .map_err(|_| "The wake-ups of a bot you imported before could not be read. Try again in a moment.")?
        .into_iter()
        .filter(|wake| linked.wakes.contains(&wake.letters))
        .collect();
    schedules::compare(bot, &linked, &wakes);
    for i in &mut bot.items {
        i.have = match &i.content {
            Content::Persona(t) => details.contains(t.trim()) || linked.personas.contains(&text_digest(t)),
            Content::Memory(_) | Content::Note(..) => notes.has(&i.name, &i.content),
            Content::Skill(p) => linked.skills.contains(&p.name),
            Content::Wake(_) => continue,
            Content::Mcp(_) => linked.integrations.contains_key(&integration_name(id, i)),
            Content::Chat { id, .. } => linked.chats.contains(id),
            Content::None => false,
        };
    }
    Ok(())
}
#[derive(Deserialize)]
struct Asked {
    /// A known source, or `file`: a ZIP the person picked, whose source the box recognises.
    source: String,
    path: Option<PathBuf>,
}
#[derive(Deserialize)]
struct Preview {
    /// One source, as before; or several, each a group of the answer.
    source: Option<String>,
    path: Option<PathBuf>,
    sources: Option<Vec<Asked>>,
}
/// What the apply refusal for a preview that expired or was replaced says, for a client to
/// preview again.
const EXPIRED: &str = "previewExpired";
#[derive(Deserialize)]
struct Apply {
    token: String,
    #[serde(default, rename = "firstRun")]
    first_run: bool,
    bots: Vec<Choice>,
}
#[derive(Deserialize)]
struct Choice {
    key: String,
    decision: Decision,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Decision {
    Import,
    Update,
    Leave,
}
struct Stage {
    token: String,
    at: Instant,
    plans: Vec<Plan>,
}
type Staging = Arc<Mutex<Option<Stage>>>;
fn refusal(message: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, message)
}
fn typed<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Refusal> {
    serde_json::from_value(value).map_err(|_| refusal("That import answer could not be read."))
}
fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Refusal> {
    serde_json::from_slice(bytes).map_err(|_| refusal("Choose a source and the items to import."))
}
/// One source read for a preview: its plan, or why it couldn't be.
fn read_one(bots: &Bots, asked: Asked) -> Result<Plan, (Option<Source>, String)> {
    let known = if asked.source == "file" {
        None
    } else {
        Some(
            serde_json::from_value::<Source>(json!(asked.source))
                .map_err(|_| (None, "Choose a source and the items to import.".to_owned()))?,
        )
    };
    let path = match (asked.path, known) {
        (Some(path), _) => path,
        (None, Some(source)) => Source::known(&bots.inner.account)
            .into_iter()
            .find(|(s, _)| *s == source)
            .map(|(_, p)| p)
            .ok_or((known, "Choose the source folder or ZIP.".to_owned()))?,
        (None, None) => return Err((None, "Choose the ZIP file to import.".into())),
    };
    let source = match known {
        Some(source) => source,
        None => read::sniff(&path).map_err(|e| (None, e))?,
    };
    read::read(source, &path, &bots.inner.account, &schedules::zone(bots)).map_err(|e| (Some(source), e))
}
/// Picks a bot's face/look deterministically at preview: its own stored look when already in
/// Kuvo, else a stable pick from this computer's kit seeded by its identity so the face is
/// identical at preview, in the sidebar, and after import.
fn pick_look(bots: &Bots, existing: Option<&str>, id: &str) -> Value {
    if let Some(existing) = existing
        && let Some(here) = BotHere::read(bots.bots_folder(), existing)
        && let Some(look) = here.look()
        && look.get("color").and_then(Value::as_str).is_some()
        && look.get("shape").and_then(Value::as_str).is_some()
        && look.get("face").and_then(Value::as_str).is_some()
    {
        return look;
    }
    const DEFAULT_COLORS: &[&str] = &[
        "mint", "sky", "indigo", "violet", "pink", "coral", "orange", "amber", "lime",
    ];
    const DEFAULT_SHAPES: &[&str] = &["round", "squircle", "pebble", "gem", "bloom"];
    let kit = bots.kit();
    let colors: Vec<&str> = match &kit {
        Some(kit) if !kit.looks.colors.is_empty() => {
            let bright: Vec<&str> = kit
                .looks
                .colors
                .iter()
                .map(String::as_str)
                .filter(|c| *c != "graphite" && kuvo_protocol::bot_look::given_by_itself(c))
                .collect();
            if bright.is_empty() {
                kit.looks.colors.iter().map(String::as_str).collect()
            } else {
                bright
            }
        }
        _ => DEFAULT_COLORS.to_vec(),
    };
    let shapes: Vec<&str> = match &kit {
        Some(kit) if !kit.looks.shapes.is_empty() => {
            let primary: Vec<&str> = DEFAULT_SHAPES
                .iter()
                .copied()
                .filter(|s| kit.looks.shapes.iter().any(|k| k == s))
                .collect();
            if primary.is_empty() {
                kit.looks.shapes.iter().map(String::as_str).collect()
            } else {
                primary
            }
        }
        _ => DEFAULT_SHAPES.to_vec(),
    };
    let face = match &kit {
        Some(kit) if kit.looks.faces.iter().any(|f| f == "calm") => "calm",
        Some(kit) if !kit.looks.faces.is_empty() => kit.looks.faces[0].as_str(),
        _ => "calm",
    };
    let a = u32::from_str_radix(id.get(0..8).unwrap_or("0"), 16).unwrap_or(0) as usize;
    let b = u32::from_str_radix(id.get(8..16).unwrap_or("0"), 16).unwrap_or(0) as usize;
    json!({
        "color": colors[a % colors.len()],
        "shape": shapes[b % shapes.len()],
        "face": face,
    })
}

pub(super) fn register(bots: &Bots, routes: &mut Registry) {
    reminders::register(bots, routes);
    let runs = run::RunManager::load(bots.clone());
    if runs.has_pending_notice() {
        let resume = runs.clone();
        bots.after_notices(move || {
            let resume = resume.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    resume.resume_notice().await;
                });
            }
        });
    }
    runs.register(routes);
    let staging: Staging = Default::default();
    let here = bots.clone();
    routes.register::<sources::Spec, _, _>(Access::Desktop, move |_| {
        let bots = here.clone();
        async move {
            let found = read::Source::known(&bots.inner.account)
                .into_iter()
                .map(|(source, path)| json!({"source":source,"name":source.name(),"path":path}))
                .collect::<Vec<_>>();
            Ok(RouteReply::json::<200>(typed(json!({"sources":found}))?))
        }
    });
    let here = bots.clone();
    let kept = staging.clone();
    routes.register::<preview::Spec, _, _>(Access::Desktop, move |call| {
        let bots = here.clone();
        let staging = kept.clone();
        async move {
            let request: Preview = parse(&call.request.body)?;
            let several = request.sources.is_some();
            let asked = match (request.sources, request.source) {
                (Some(sources), _) if !sources.is_empty() && sources.len() <= 8 => sources,
                (None, Some(source)) => vec![Asked { source, path: request.path }],
                _ => return Err(refusal("Choose a source and the items to import.")),
            };
            let mut stage = staging.lock().await;
            *stage = None;
            let reader = bots.clone();
            let read = tokio::task::spawn_blocking(move || {
                asked
                    .into_iter()
                    .map(|one| read_one(&reader, one))
                    .collect::<Vec<_>>()
            })
            .await
            .map_err(|_| refusal("The source could not be read."))?;
            let mut plans = Vec::new();
            let mut groups = Vec::new();
            let mut wires = BTreeSet::new();
            let mut has_problems = false;
            for one in read {
                let mut plan = match one {
                    Ok(plan) => plan,
                    // One source alone, as before: its refusal. Several: said in its group.
                    Err((_, problem)) if !several => return Err(refusal(problem)),
                    Err((source, problem)) => {
                        has_problems = true;
                        let name = source.map_or("A file", Source::name);
                        groups.push(json!({"source": source, "name": name, "title": name, "problem": problem, "bots": []}));
                        continue;
                    }
                };
                let mut keys = BTreeSet::new();
                for bot in &mut plan.bots {
                    if !keys.insert(bot.key.clone()) {
                        return Err(refusal("The source contains repeated bot identifiers."));
                    }
                    let id = identity(plan.source, &plan.identity, &bot.key);
                    bot.existing = find(&bots, &id);
                    if let Some(existing) = bot.existing.clone() {
                        mark_have(&bots, bot, &existing, &id).map_err(refusal)?;
                    }
                    bot.wire = wire(plan.source, &bot.key);
                    if !wires.insert(bot.wire.clone()) {
                        bot.wire = format!("{}-{}", bot.wire, wires.len());
                        wires.insert(bot.wire.clone());
                    }
                    bot.look = pick_look(&bots, bot.existing.as_deref(), &id);
                }
                // New bots first, then those to update, then those up to date.
                plan.bots.sort_by_key(|bot| bot.standing());
                groups.push(words::group(&plan));
                plans.push(plan);
            }
            let token = new_id();
            let mut answer = json!({
                "token": token,
                "groups": groups,
                "bots": plans.iter().flat_map(|p| p.bots.iter().map(BotPlan::said)).collect::<Vec<_>>(),
            });
            if let Some(folded) = words::up_to_date(&plans) {
                answer["upToDate"] = folded;
            }
            let place = if bots.inner.is_mac {
                "this Mac"
            } else {
                bots.inner.computer.as_str()
            };
            if let Some(nothing) = words::nothing_new(&plans, has_problems, place) {
                answer["nothingNew"] = json!(nothing);
            }
            if let [plan] = plans.as_slice() {
                answer["source"] = json!(plan.source);
                answer["sourceName"] = json!(plan.source.name());
            }
            *stage = Some(Stage { token, at: Instant::now(), plans });
            Ok(RouteReply::json::<200>(typed(answer)?))
        }
    });
    routes.register::<apply::Spec, _, _>(Access::Desktop, move |call| {
        let staging = staging.clone();
        let runs = runs.clone();
        async move {
            let request: Apply = parse(&call.request.body)?;
            if runs.is_running().await {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "An import is already running.",
                ));
            }
            let mut slot = staging.lock().await;
            if !slot.as_ref().is_some_and(|s| {
                s.token == request.token && s.at.elapsed() < Duration::from_secs(900)
            }) {
                return Err(Refusal::json(
                    StatusCode::BAD_REQUEST,
                    json!({"message":"Preview the source again before importing.","reason":EXPIRED}),
                ));
            }
            let mut choices = BTreeMap::new();
            for c in request.bots {
                if choices.insert(c.key.clone(), c).is_some() {
                    return Err(refusal("Choose each bot only once."));
                }
            }
            let Some(current) = slot.as_ref() else {
                unreachable!("checked");
            };
            if choices.keys().any(|k| {
                !current
                    .plans
                    .iter()
                    .any(|p| p.bots.iter().any(|b| &b.wire == k))
            }) {
                return Err(refusal("That bot was not in the preview."));
            }
            let stage = slot.take().expect("checked");
            drop(slot);
            let run = runs.start(stage, choices, request.first_run).await?;
            let bots = run["bots"].clone();
            Ok(RouteReply::json::<200>(typed(json!({ "run": run, "bots": bots }))?))
        }
    });
}

/// The chats of `bot`, now the bot `made` here, that it hasn't yet: each made a conversation of
/// its work, holding the past chat (its agent is handed it on its next turn), and noted in its
/// link so a re-import brings only new ones. One that can't be made stays to come next time.
/// Brings the bot's ready chats over as its conversations, each once; how many couldn't come.
async fn bring_chats(bots: &Bots, bot: &BotPlan, made: &str, source: Source) -> usize {
    let ready = || {
        bot.items
            .iter()
            .filter(|i| i.state == State::Ready && matches!(i.content, Content::Chat { .. }))
            .count()
    };
    let Some(here) = BotHere::read(bots.bots_folder(), made) else {
        return ready();
    };
    let Some(mut linked) = link(&here.folder) else {
        return ready();
    };
    let Some(engine) = bots.inner.engine.bot_engine() else {
        return bot.items.iter().filter(|i| matches!(&i.content, Content::Chat { id, .. } if i.state == State::Ready && !linked.chats.contains(id))).count();
    };
    let mut missed = 0;
    let model = here.described.get("model").cloned().unwrap_or(Value::Null);
    let name = here.described.get("name").cloned().unwrap_or_else(|| json!(bot.name));
    let mut brought = false;
    for item in &bot.items {
        let Content::Chat { id, messages } = &item.content else {
            continue;
        };
        if item.state != State::Ready || linked.chats.contains(id) {
            continue;
        }
        let stem = format!("{:x}", Sha256::digest(format!("{made}/{id}").as_bytes()));
        let rows: Vec<Value> = messages
            .iter()
            .enumerate()
            .map(|(n, (user, text, at))| {
                let id = format!("msg_imp{}_{n:05}", &stem[..12]);
                if *user {
                    json!({"type":"user","id":id,"text":text,"time":{"created":at}})
                } else {
                    json!({"type":"assistant","id":id,"agent":"build","time":{"created":at,"completed":at},"content":[{"type":"text","text":text}],"finish":"stop"})
                }
            })
            .collect();
        let body = json!({
            "title": item.name,
            "location": {"directory": here.folder.join("workspace")},
            "model": model,
            "metadata": {"kuvo": {"startedBy": here.session, "by": {"bot": made, "name": name}, "importedFrom": source.name()}},
        });
        if engine.agent_create_with_history(body, rows).await.is_ok() {
            linked.chats.push(id.clone());
            brought = true;
        } else {
            missed += 1;
        }
    }
    if brought && let Ok(bytes) = serde_json::to_vec(&linked) {
        let _ = atomic(&here.folder.join(LINK), &bytes);
    }
    missed
}

struct Material {
    job: Job,
    /// The persona's digests, for the link.
    personas: Vec<String>,
    memory: String,
    skills: Vec<SkillPackage>,
    wakes: Vec<schedules::Routine>,
    mcp: BTreeMap<String, Value>,
}
fn material(bot: &BotPlan, id: &str, existing: &str) -> Material {
    let mut m = Material {
        job: Job {
            line: format!("Imported: {}", bot.name)
                .chars()
                .take(200)
                .collect(),
            details: String::new(),
        },
        personas: vec![],
        memory: String::new(),
        skills: vec![],
        wakes: vec![],
        mcp: BTreeMap::new(),
    };
    for i in &bot.items {
        if i.state == State::Skipped {
            continue;
        }
        match &i.content {
            Content::Persona(t) => {
                m.personas.push(text_digest(t));
                m.job.details.push_str(t);
                m.job.details.push_str("\n\n")
            }
            Content::Memory(_) | Content::Note(..) => {}
            Content::Skill(p) => {
                if !m.skills.iter().any(|s| s.name == p.name) {
                    m.skills.push(p.clone())
                }
            }
            Content::Wake(routine) => {
                if !i.have {
                    m.wakes.push(routine.clone());
                }
            }
            Content::Mcp(v) => {
                m.mcp.insert(integration_name(id, i), v.clone());
            }
            Content::Chat { .. } => {}
            Content::None => {}
        }
    }
    if let Some(line) = m
        .job
        .details
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
    {
        m.job.line = super::job::job_line(line).chars().take(200).collect();
    }
    let long = m.job.details.chars().count() > 8000;
    m.memory = memories::Notes::new(existing, bot).merged(bot, long.then_some(m.job.details.as_str()));
    if long {
        m.job.details = m.job.details.chars().take(7800).collect();
        m.job
            .details
            .push_str("\n\nThe full imported instructions are in memory/kuvo-import.md.");
    }
    m
}
fn ioerr(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}
fn atomic(p: &Path, b: &[u8]) -> io::Result<()> {
    kuvo_store::files::write_atomic(p, b)
}
fn prepare(
    folder: &Path,
    home: &Path,
    account: &Path,
    m: &Material,
    id: &str,
) -> io::Result<(Link, Vec<Wake>)> {
    let mut linked = Link {
        identity: id.into(),
        personas: m.personas.clone(),
        integrations: m
            .mcp
            .iter()
            .map(|(name, value)| (name.clone(), value_digest(value)))
            .collect(),
        ..Default::default()
    };
    let mut store = SkillStore::for_home(home, account);
    store.skills_dir = folder.join(BOT_SKILLS);
    for skill in &m.skills {
        store
            .write_skill_package(skill, None)
            .map_err(|_| ioerr("A skill could not be installed."))?;
        linked.skills.push(skill.name.clone());
    }
    let mut wakes = Vec::new();
    let zone = crate::wakes::clock::zone_of(folder);
    for routine in &m.wakes {
        let schedules::Routine { every, seconds, note, letters, .. } = routine;
        if routine.converted_for.as_ref().is_some_and(|target| *target != zone) {
            return Err(ioerr("The time zone changed. Preview this bot again."));
        }
        let now = crate::wakes::now();
        let due = if *seconds == 0 {
            crate::wakes::clock::next(&zone, now - 8 * 86400, every, now + 60)
        } else if *seconds < 0 {
            let period = -*seconds;
            let offset = jiff::Timestamp::from_second(now)
                .map(|t| i64::from(zone.to_offset(t).seconds()))
                .unwrap_or_default();
            (now + 60 + offset).div_euclid(period) * period + period - offset
        } else {
            now + *seconds
        };
        let letters = match letters {
            Some(id) => id.clone(),
            None => changes::letters()?,
        };
        let wake = changes::new_wake(&zone, letters, due, Some(every), None, note)?;
        linked.wake_stamps.insert(wake.letters.clone(), routine.stamp(&wake));
        wakes.push(wake);
    }
    linked.wakes = wakes.iter().map(|wake| wake.letters.clone()).collect();
    atomic(&folder.join(LINK), &serde_json::to_vec(&linked)?)?;
    Ok((linked, wakes))
}
fn value_digest(value: &Value) -> String {
    // The settings migration explicitly writes the default code-mode choice
    // at startup. Its absence and false mean the same thing.
    let mut canonical = value.clone();
    if canonical["codemode"] == false {
        if let Some(map) = canonical.as_object_mut() {
            map.remove("codemode");
        }
    }
    format!(
        "{:x}",
        Sha256::digest(kuvo_services::config::sorted_json(&canonical).as_bytes())
    )
}
fn integration_changes(
    bots: &Bots,
    old: &BTreeMap<String, String>,
    next: &BTreeMap<String, Value>,
) -> Result<Value, String> {
    let config = bots.config();
    if old.is_empty() && next.is_empty() {
        return Ok(json!([]));
    }
    if !config.owns_settings() {
        return Err("This computer’s integration settings are unavailable.".into());
    }
    let SettingsRead::Ok(settings) = config.read_settings() else {
        return Err("The integration settings could not be read.".into());
    };
    let mut changes = Vec::new();
    let mut undo = Vec::new();
    for key in old.keys().chain(next.keys()).collect::<BTreeSet<_>>() {
        let before = map_value_at(&settings, &[SERVERS[0], SERVERS[1], key])
            .cloned()
            .unwrap_or(Value::Null);
        if let Some(previous) = old.get(key) {
            // An integration configured by the person since its import is no longer
            // ours to reset. Keep its arguments, sign-in and on/off choice.
            if !before.is_null() && value_digest(&before) != *previous {
                continue;
            }
        } else if !before.is_null() {
            return Err("An integration already has that name.".into());
        }
        let after = next.get(key).cloned().unwrap_or(Value::Null);
        changes.push(json!({"path":[SERVERS[0],SERVERS[1],key],"value":after,"was":before}));
        undo.push(json!({"path":[SERVERS[0],SERVERS[1],key],"value":before,"was":after}));
    }
    if changes.is_empty() {
        return Ok(json!([]));
    }
    match config.change_settings(&json!(changes)) {
        SettingsChanged::Ok(_) => Ok(json!(undo)),
        _ => Err("The integrations could not be saved.".into()),
    }
}
fn undo_integrations(bots: &Bots, undo: Value) -> Result<(), String> {
    if undo.as_array().is_some_and(|a| a.is_empty()) {
        return Ok(());
    }
    match bots.config().change_settings(&undo) {
        SettingsChanged::Ok(_) => Ok(()),
        _ => Err("The import failed and its integration changes could not be undone.".into()),
    }
}
// A new bot whose creation is interrupted must not leave disabled integration
// rows behind. The receipt holds only the sanitized entries this import owns.
fn receipts(bots: &Bots) -> PathBuf {
    bots.inner.run.join("bot-import")
}
fn receipt(bots: &Bots, identity: &str) -> PathBuf {
    receipts(bots).join(format!("{identity}.json"))
}
pub(super) fn recover(bots: &Bots) {
    for entry in crate::wakes::folder::names(&receipts(bots)) {
        let Some(id) = entry
            .strip_suffix(".json")
            .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        let file = receipts(bots).join(&entry);
        if find(bots, id).is_some() {
            let _ = fs::remove_file(file);
            continue;
        }
        let Ok(text) = fs::read(&file) else { continue };
        let Ok(entries) = serde_json::from_slice::<BTreeMap<String, Value>>(&text) else {
            continue;
        };
        let config = bots.config();
        let SettingsRead::Ok(settings) = config.read_settings() else {
            continue;
        };
        let changes: Vec<_> = entries
            .iter()
            .filter_map(|(key, value)| {
                if !key.starts_with(&format!("import-{}-", &id[..16])) || value["disabled"] != true
                {
                    return None;
                }
                let current = map_value_at(&settings, &[SERVERS[0], SERVERS[1], key])?;
                (value_digest(current) == value_digest(value))
                    .then(|| json!({"path":[SERVERS[0],SERVERS[1],key],"value":null,"was":current}))
            })
            .collect();
        if changes.is_empty()
            || matches!(
                config.change_settings(&json!(changes)),
                SettingsChanged::Ok(_)
            )
        {
            let _ = fs::remove_file(file);
        }
    }
}
async fn make(bots: &Bots, bot: &BotPlan, id: String) -> Result<String, String> {
    let m = material(bot, &id, "");
    // Same limits as Edit Bot, before any writes.
    super::job::given_job(&json!({"line":m.job.line,"details":m.job.details}))
        .map_err(str::to_owned)?;
    let receipt = receipt(bots, &id);
    if !m.mcp.is_empty() {
        atomic(
            &receipt,
            &serde_json::to_vec(&m.mcp).map_err(|_| "Could not prepare the import.")?,
        )
        .map_err(|_| "Could not prepare the import.")?;
    }
    let undo = match integration_changes(bots, &BTreeMap::new(), &m.mcp) {
        Ok(undo) => undo,
        Err(error) => {
            let _ = fs::remove_file(&receipt);
            return Err(error);
        }
    };

    let home = bots.inner.home.clone();
    let account = bots.inner.account.clone();
    let job = m.job.clone();
    let mut given = json!({"name":bot.name});
    if bot.look.is_object() {
        given["look"] = bot.look.clone();
    }
    let made = bots
        .make_with(
            given,
            Some(Setup {
                job,
                prepare: Box::new(move |folder, _| {
                    if !m.memory.is_empty() {
                        let main = fs::read_to_string(folder.join("MEMORY.md"))?;
                        memories::write(folder, &main, &main, "", &m.memory)?;
                    }
                    prepare(folder, &home, &account, &m, &id).and_then(|(_, wakes)| changes::keep_with(folder, wakes))
                }),
            }),
        )
        .await;
    match made {
        Ok(v) => {
            let _ = fs::remove_file(&receipt);
            v["bot"]["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or("The new bot was not returned.".into())
        }
        Err((_, _)) => {
            undo_integrations(bots, undo)?;
            let _ = fs::remove_file(&receipt);
            Err("Couldn’t create this bot. Nothing was changed.".into())
        }
    }
}
// Replace only imported data. Build it off to the side, then rename files; retain backups
// until Edit Bot succeeds. Unrelated memories, skills and wake-ups are not touched.
struct Replacement {
    from: PathBuf,
    to: PathBuf,
    backup: PathBuf,
    had: bool,
    placed: bool,
}
struct Replacements(Vec<Replacement>);
impl Replacements {
    fn move_one(&mut self, from: PathBuf, to: PathBuf, backup: PathBuf, expected_note: Option<&str>) -> io::Result<()> {
        let had = to.symlink_metadata().is_ok();
        if let Some(p) = to.parent() {
            fs::create_dir_all(p)?;
        }
        if had {
            fs::rename(&to, &backup)?;
        }
        self.0.push(Replacement {
            from,
            to,
            backup,
            had,
            placed: false,
        });
        let x = self.0.last_mut().expect("added");
        // Direct edits don't take the bot lock. Check the note we actually moved
        // aside so even an edit after staging comes back through rollback.
        if let Some(expected) = expected_note {
            let actual = if had {
                io::read_to_string(kuvo_os::files::open_payload(&x.backup)?)?
            } else {
                String::new()
            };
            if actual != expected {
                return Err(ioerr("The bot’s memory changed while preparing the update."));
            }
        }
        if x.from.exists() {
            kuvo_os::files::place_exclusive(&x.from, &x.to)?;
            x.placed = true
        }
        Ok(())
    }
    fn rollback(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        for x in self.0.drain(..).rev() {
            if x.placed {
                if let Err(e) = fs::rename(&x.to, &x.from) {
                    result = Err(e);
                    continue;
                }
            }
            if x.had {
                if let Err(e) = kuvo_os::files::place_exclusive(&x.backup, &x.to) {
                    result = Err(e)
                }
            }
        }
        result
    }
}
async fn update(
    bots: &Bots,
    bot: &BotPlan,
    id: String,
    existing: &str,
) -> Result<(), String> {
    let here = BotHere::read(bots.bots_folder(), existing).ok_or("The bot is no longer here.")?;
    let _one = bots.one_at_a_time(&here.session).await;
    let here = BotHere::read(bots.bots_folder(), existing).ok_or("The bot is no longer here.")?;
    if here.moving() {
        return Err("That bot is moving to another computer.".into());
    }
    let activity = bots.inner.peers.view().activity(
        Some(&here.session),
        Some(existing),
        false,
        bots.inner.peers.now(),
    );
    if activity.working > 0 || activity.asking > 0 {
        return Err("Wait until the bot finishes its current work before updating it.".into());
    }
    let _turn = bots.wakes().turn().await.map_err(|not| not.words.unwrap_or_default())?;
    let folder = here.folder.clone();
    for rel in [
        "memory",
        BOT_SKILLS,
        LINK,
        "MEMORY.md",
    ] {
        if folder
            .join(rel)
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(
                "The bot has a linked folder or file. Its import was left unchanged.".into(),
            );
        }
    }
    let old = link(&folder)
        .filter(|l| l.identity == id)
        .ok_or("The import link is no longer here.")?;
    let imported = memories::read(&folder)?;
    let m = material(bot, &id, &imported);
    super::job::given_job(&json!({"line":m.job.line,"details":m.job.details}))
        .map_err(str::to_owned)?;
    let stage = tempfile::Builder::new()
        .prefix(".import-")
        .tempdir_in(&folder)
        .map_err(|_| "Could not prepare the import.")?;
    let root = stage.path().join("new");
    fs::create_dir_all(&root).map_err(|_| "Could not prepare the import.")?;
    bots.zone_files()
        .write(&root)
        .map_err(|_| "Could not prepare the import.")?;
    let memory = fs::read_to_string(folder.join("MEMORY.md"))
        .map_err(|_| "The bot’s memory could not be read.")?;
    let starter = bots.kit().map(|kit| kit.memory_for(here.name())).unwrap_or_default();
    let mut paths = memories::write(&root, &memory, &starter, &imported, &m.memory)
        .map_err(|_| "Could not prepare the memory.")?;
    let (mut linked, wakes) = prepare(
        &root,
        &bots.inner.home,
        &bots.inner.account,
        &m,
        &id,
    )
    .map_err(|_| "Could not prepare the imported files.")?;
    let database = &bots.wakes().places().database;
    from_files::take_brought(&bots.inner.home, existing).map_err(|_| "The bot’s wake-ups could not be read.")?;
    let has = database.read(|tables| tables.wakes(existing)).map_err(|_| "The bot’s wake-ups could not be read.")?;
    let replaced_wakes = bot.wake_changes.replacements(&old, &has, &mut linked)?;
    // The chats it brought over are conversations of the bot now: kept, never brought twice.
    if !old.chats.is_empty() || !old.wakes.is_empty() {
        linked.chats = old.chats.clone();
        serde_json::to_vec(&linked)
            .map_err(io::Error::from)
            .and_then(|bytes| atomic(&root.join(LINK), &bytes))
            .map_err(|_| "Could not prepare the imported files.")?;
    }
    // A user skill with the same name is not ours to replace.
    for name in &linked.skills {
        if !old.skills.contains(name)
            && folder
                .join(BOT_SKILLS)
                .join(name)
                .symlink_metadata()
                .is_ok()
        {
            return Err("A skill with that name already exists.".into());
        }
    }
    let before_job = job_of(&here, false);
    let mut swaps = Replacements(vec![]);
    paths.push(PathBuf::from(LINK));
    for name in old
        .skills
        .iter()
        .chain(&linked.skills)
        .collect::<BTreeSet<_>>()
    {
        paths.push(PathBuf::from(BOT_SKILLS).join(name));
    }
    if has.len() - replaced_wakes.len() + wakes.len() > WAKE_LIMIT {
        return Err(format!("This bot would have more than {WAKE_LIMIT} wake-ups."));
    }
    if fs::read_to_string(folder.join("MEMORY.md")).ok().as_ref() != Some(&memory)
        || memories::read(&folder)? != imported
    {
        return Err(
            "The bot’s memory changed while preparing the update. Preview it again.".into(),
        );
    }
    let undo = integration_changes(bots, &old.integrations, &m.mcp)?;
    let replaced = paths.into_iter().enumerate().try_for_each(|(i, p)| {
        let expected = match p.to_str() {
            Some(MEMORY) => Some(imported.as_str()),
            Some("MEMORY.md") => Some(memory.as_str()),
            _ => None,
        };
        swaps.move_one(
            root.join(&p),
            folder.join(&p),
            stage.path().join(format!("backup-{i}")),
            expected,
        )
    });
    // A persona the source still has as it was brought over stays as the person has it now.
    let job = if bot.items.iter().filter(|i| matches!(i.content, Content::Persona(_))).all(|i| i.have) {
        json!({"job":{"line":before_job.line,"details":before_job.details}})
    } else {
        json!({"job":{"line":m.job.line,"details":m.job.details}})
    };
    let place = kuvo_store::wakes::Place { id: existing.to_owned(), ..Default::default() };
    let swapped = replaced.is_ok().then(|| database.write(|tables| changes::swap(tables, &place, &replaced_wakes, &wakes)));
    if let Some(Ok(_)) = &swapped
        && bots
            .change_locked(
                existing,
                job,
                None,
                None,
            )
            .await
            .is_ok()
    {
        return Ok(());
    }
    let brought_back = match &swapped {
        Some(Ok(was)) => {
            let added: Vec<_> = wakes.iter().map(|w| w.letters.clone()).collect();
            database.write(|tables| changes::swap(tables, &place, &added, was)).is_ok()
        }
        _ => true,
    };
    let restored = swaps.rollback();
    let integrations = undo_integrations(bots, undo);
    let job = bots
        .change_locked(
            existing,
            json!({"job":{"line":before_job.line,"details":before_job.details}}),
            None,
            None,
        )
        .await;
    if !brought_back || restored.is_err() || integrations.is_err() || job.is_err() {
        let _ = stage.keep();
        return Err("The update failed and could not be fully undone.".into());
    }
    Err("The update failed. The bot was left as it was.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_edited_after_staging_is_restored_instead_of_replaced() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("kuvo-import.md");
        let staged = root.path().join("new");
        fs::write(&file, "An edit during the update").unwrap();
        fs::write(&staged, "Previously read\n- More").unwrap();
        let mut swaps = Replacements(vec![]);
        assert!(swaps.move_one(staged, file.clone(), root.path().join("backup"), Some("Previously read")).is_err());
        swaps.rollback().unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "An edit during the update");
    }

    #[test]
    fn an_update_that_stops_halfway_puts_the_bots_skills_back() {
        let root = tempfile::tempdir().unwrap();
        let (bot, new, kept) = (root.path().join("bot"), root.path().join("new"), root.path().join("kept"));
        let write = |folder: &Path, skill: &str, text: &str| {
            fs::create_dir_all(folder.join(BOT_SKILLS).join(skill)).unwrap();
            fs::write(folder.join(BOT_SKILLS).join(skill).join("SKILL.md"), text).unwrap();
        };
        write(&bot, "notes", "before");
        write(&bot, "gone", "before");
        write(&new, "notes", "after");
        write(&new, "added", "after");
        fs::create_dir_all(&kept).unwrap();
        let mut swaps = Replacements(vec![]);
        for name in ["notes", "gone", "added"] {
            let at = Path::new(BOT_SKILLS).join(name);
            swaps.move_one(new.join(&at), bot.join(&at), kept.join(name), None).unwrap();
        }
        let has = |name: &str| fs::read_to_string(bot.join(BOT_SKILLS).join(name).join("SKILL.md")).ok();
        assert_eq!([has("notes"), has("gone"), has("added")], [Some("after".into()), None, Some("after".into())]);
        swaps.rollback().unwrap();
        assert_eq!([has("notes"), has("gone"), has("added")], [Some("before".into()), Some("before".into()), None]);
    }
}
