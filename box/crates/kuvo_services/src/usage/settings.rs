//! Versioned usage preferences. The main computer accepts shared changes;
//! an independent computer keeps its own settings at the existing disk path.
use super::readings::Milestone;
use http::StatusCode;
use kuvo_protocol::{
    JsonStatus, Route, RouteSpec,
    shape::{Primitive, Shape},
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_setup::usage_notices::{self, Delivery};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use tokio::sync::Mutex;

const PARTS: &[&str] = &[
    kuvo_setup::auto_archive::DAYS,
    kuvo_setup::auto_archive::MERGED,
    "layout",
    "providers",
    "totalSpend",
    "codexFallback",
    "notifications",
    "pauseCaps",
    kuvo_setup::activity_card::UNIT,
    kuvo_setup::bot_suggestions::UNIT,
    kuvo_setup::ring_pins::UNIT,
];
/// How long the main computer has to answer a change sent to it.
const MAIN_ANSWERS: std::time::Duration = std::time::Duration::from_secs(8);

/// How settings are written here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Write {
    /// One that changed since it was read is left out (`stale`); the others are kept.
    EachAlone,
    /// All of them or none.
    Together,
    /// What an app had before: only where nothing is kept yet.
    Import,
}
const LAYOUT: &[&str] = &[
    "placed",
    "providerOrder",
    "pinned",
    "expanded",
    "expandOnEnable",
    "seeded",
];

#[derive(Clone, Debug, Serialize)]
struct Stamp {
    v: u64,
    by: String,
    #[serde(skip_serializing_if = "is_false")]
    imported: bool,
}
fn is_false(value: &bool) -> bool {
    !*value
}
impl Stamp {
    fn version(&self) -> String {
        format!(
            "{}/{}{}",
            self.v,
            self.by,
            if self.imported { "/i" } else { "" }
        )
    }
}
#[derive(Clone, Debug, Serialize)]
struct Unit {
    value: Value,
    stamp: Stamp,
}
#[derive(Clone, Default, Debug, Serialize)]
struct Settings {
    units: BTreeMap<String, Unit>,
    imported: bool,
}

// Absence keeps the existing behavior. A mode this version cannot read
// must never fall through to an enabled legacy switch.
fn shared_delivery(shared: Option<&kuvo_setup::UsageSetup>, milestone: Milestone) -> Option<Delivery> {
    if milestone != Milestone::UnderTenPercent {
        return Some(Delivery::Never);
    }
    let value = shared?.notices.get(usage_notices::UNDER_TEN)?;
    Some(Delivery::read(value).unwrap_or(Delivery::Never))
}

impl Settings {
    /// COMPAT(2027-03-11): Read each independently versioned part. Older readers retain bounded
    /// future parts without interpreting them as settings they recognize.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    fn from_saved(value: &Value, future_limit: usize) -> Self {
        let mut settings = Self {
            imported: value["imported"] == true,
            ..Self::default()
        };
        let Some(parts) = value["units"].as_object() else {
            return settings;
        };
        let mut future = 0;
        for (name, kept) in parts {
            let stamp = &kept["stamp"];
            let Some(version) = stamp["v"]
                .as_f64()
                .filter(|v| (0.0..=9_007_199_254_740_991.0).contains(v) && v.fract() == 0.0)
            else {
                continue;
            };
            let Some(by) = stamp["by"]
                .as_str()
                .filter(|by| by.encode_utf16().count() <= 200)
            else {
                continue;
            };
            let Some(value) = kept.get("value") else {
                continue;
            };
            let value = if PARTS.contains(&name.as_str()) {
                let Some(value) = checked(name, value) else {
                    continue;
                };
                value
            } else {
                if future >= future_limit
                    || name.len() > 40
                    || !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                    || !name.bytes().all(|b| b.is_ascii_alphanumeric())
                    || matches!(
                        name.as_str(),
                        "constructor"
                            | "toString"
                            | "valueOf"
                            | "hasOwnProperty"
                            | "isPrototypeOf"
                            | "propertyIsEnumerable"
                            | "toLocaleString"
                    )
                    || kuvo_wire::json::canonical(value).encode_utf16().count() > 64_000
                {
                    continue;
                }
                future += 1;
                value.clone()
            };
            settings.units.insert(
                name.clone(),
                Unit {
                    value,
                    stamp: Stamp {
                        v: version as u64,
                        by: by.to_owned(),
                        imported: stamp["imported"] == true,
                    },
                },
            );
        }
        settings
    }
}

fn id(value: &str, max: usize) -> bool {
    !value.is_empty() && value.encode_utf16().count() <= max && !value.chars().any(|c| c < ' ')
}
fn ids(value: &Value) -> Option<Value> {
    let list = value.as_array()?;
    if list.len() > 1000 {
        return None;
    }
    let mut result = vec![];
    for item in list {
        if !id(item.as_str()?, 200) {
            return None;
        }
        if !result.contains(item) {
            result.push(item.clone());
        }
    }
    Some(json!(result))
}
fn checked(name: &str, value: &Value) -> Option<Value> {
    if matches!(name, kuvo_setup::auto_archive::DAYS | kuvo_setup::auto_archive::MERGED) {
        return kuvo_setup::auto_archive::checked(name, value);
    }
    if name == kuvo_setup::activity_card::UNIT {
        return kuvo_setup::activity_card::checked(value);
    }
    if name == kuvo_setup::bot_suggestions::UNIT {
        return kuvo_setup::bot_suggestions::checked(value);
    }
    if name == kuvo_setup::ring_pins::UNIT {
        return kuvo_setup::ring_pins::checked(value);
    }
    if name == "pauseCaps" {
        return kuvo_setup::pause_caps::checked(value);
    }
    if name == "codexFallback" {
        return (value.is_null() || value.as_str().is_some_and(|model| id(model, 200)))
            .then(|| value.clone());
    }
    let mut fields = value.as_object()?.clone();
    let empty = json!([]);
    match name {
        "layout" => {
            let order = value["metricOrder"].as_object()?;
            if order.len() > 200 {
                return None;
            }
            let mut clean = Map::new();
            for (name, list) in order {
                if !id(name, 200) {
                    return None;
                }
                clean.insert(name.clone(), ids(list)?);
            }
            fields.insert("metricOrder".into(), json!(clean));
            for key in LAYOUT {
                fields.insert((*key).into(), ids(value.get(key).unwrap_or(&empty))?);
            }
        }
        "providers" => {
            fields.insert("enabled".into(), ids(value.get("enabled")?)?);
            fields.insert("known".into(), ids(value.get("known").unwrap_or(&empty))?);
        }
        "notifications" => {
            for key in ["underTenPercent", "healthyToClose", "closeToRunningOut"] {
                value[key].as_bool()?;
            }
        }
        "totalSpend" => {
            value["show"].as_bool()?;
            for key in ["period", "metric"] {
                if !value[key].as_str().is_some_and(|s| id(s, 40)) {
                    fields.shift_remove(key);
                }
            }
        }
        _ => return None,
    }
    let unknown = fields
        .iter()
        .filter(|(key, _)| !known_fields(name, key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<Map<_, _>>();
    if kuvo_wire::json::canonical(&Value::Object(unknown))
        .encode_utf16()
        .count()
        > 16_000
    {
        fields.retain(|key, _| known_fields(name, key));
    }
    Some(Value::Object(fields))
}

fn known_fields(name: &str, key: &str) -> bool {
    match name {
        "pauseCaps" => ["default", "accounts", "conversations"].contains(&key),
        "layout" => LAYOUT.contains(&key) || key == "metricOrder",
        "providers" => ["enabled", "known"].contains(&key),
        "notifications" => {
            ["underTenPercent", "healthyToClose", "closeToRunningOut"].contains(&key)
        }
        "totalSpend" => ["show", "period", "metric"].contains(&key),
        _ => false,
    }
}
fn put_back(list: &Value, previous: &Value, known: &[Value]) -> Value {
    let mut next = list.as_array().cloned().unwrap_or_default();
    if let Some(previous) = previous.as_array() {
        for (i, item) in previous.iter().enumerate() {
            if known.contains(item) || next.contains(item) {
                continue;
            }
            let index = previous[..i]
                .iter()
                .rev()
                .find_map(|p| next.iter().position(|v| v == p))
                .map_or(0, |i| i + 1);
            next.insert(index, item.clone());
        }
    }
    json!(next)
}
fn preserving(name: &str, mut value: Value, previous: &Value, knows: &Value) -> Value {
    if name == kuvo_setup::ring_pins::UNIT {
        return value;
    }
    let (Some(fields), Some(old)) = (value.as_object_mut(), previous.as_object()) else {
        return value;
    };
    for (key, item) in old {
        if !known_fields(name, key) && !fields.contains_key(key) {
            fields.insert(key.clone(), item.clone());
        }
    }
    if let (Some(cards), Some(meters)) = (knows["cards"].as_array(), knows["meters"].as_array()) {
        let keys: &[&str] = if name == "layout" {
            LAYOUT
        } else if name == "providers" {
            &["enabled", "known"]
        } else {
            &[]
        };
        for key in keys {
            let known = if name == "providers" || *key == "providerOrder" {
                cards
            } else {
                meters
            };
            fields.insert(
                (*key).into(),
                put_back(
                    fields.get(*key).unwrap_or(&Value::Null),
                    &previous[*key],
                    known,
                ),
            );
        }
        if name == "layout"
            && let (Some(order), Some(was)) = (
                fields.get_mut("metricOrder").and_then(Value::as_object_mut),
                previous["metricOrder"].as_object(),
            )
        {
            for (card, items) in was {
                let next = if !cards.contains(&json!(card)) && !order.contains_key(card) {
                    items.clone()
                } else {
                    put_back(order.get(card).unwrap_or(&Value::Null), items, meters)
                };
                order.insert(card.clone(), next);
            }
        }
    }
    value
}

/// Alerts a service can't send from here, each with why: none (every service Kuvo reads sends its).
pub fn notification_availability() -> Value {
    json!([])
}

#[derive(Clone)]
pub struct Service {
    file: PathBuf,
    setup: kuvo_setup::SetupHandle,
    unnamed: String,
    gate: Arc<Mutex<()>>,
    /// The activity card's choice sent to the setup's main computer and not yet accepted there:
    /// shown here meanwhile.
    pending_card: Arc<std::sync::Mutex<Option<Value>>>,
    /// Bumped when the pause caps or bot suggestions change, here or in the shared setup.
    changes: tokio::sync::watch::Sender<u64>,
}
impl Service {
    pub fn new(home: PathBuf, setup: kuvo_setup::SetupHandle) -> Self {
        let mut bytes = [0; 8];
        let _ = getrandom::fill(&mut bytes);
        let service = Self {
            file: home.join("agents/usage/settings.json"),
            setup,
            unnamed: format!("?{}", hex::encode(bytes)),
            gate: Arc::default(),
            pending_card: Arc::default(),
            changes: tokio::sync::watch::channel(0).0,
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let watch = service.clone();
            runtime.spawn(async move {
                let mut setup = watch.setup.clone();
                let mut known = (watch.pause_caps(), watch.bot_suggestions());
                while setup.changed().await {
                    let now = (watch.pause_caps(), watch.bot_suggestions());
                    if now != known {
                        known = now;
                        watch.changes.send_modify(|n| *n = n.wrapping_add(1));
                    }
                }
            });
        }
        service
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Where these settings are kept when this computer has no setup (watched by Settings).
    pub fn file(&self) -> &std::path::Path {
        &self.file
    }

    /// The activity card's choices, as kept: by the setup (one for every computer in it), else
    /// here; one sent to the main computer and not accepted yet shows meanwhile.
    pub fn activity_card(&self) -> Map<String, Value> {
        let shared = self.shared();
        let kept = self
            .read(shared.as_ref())
            .ok()
            .and_then(|settings| settings.units.get(kuvo_setup::activity_card::UNIT).map(|unit| unit.value.clone()))
            .unwrap_or_default();
        let mut pending = self.pending_card.lock().expect("pending card");
        if pending.as_ref().is_some_and(|waiting| *waiting == kept) {
            *pending = None;
        }
        pending.clone().unwrap_or(kept).as_object().cloned().unwrap_or_default()
    }

    /// Keeps the activity card's choices (each section's, whole): through the setup's edits where
    /// this computer is in one, so every computer takes it, else here.
    pub async fn set_activity_card(&self, chosen: Map<String, Value>) -> Result<(), Refusal> {
        let value = Value::Object(chosen);
        if self.shared().is_none() {
            self.route(Some(json!({ kuvo_setup::activity_card::UNIT: value })), false).await?;
            return Ok(());
        }
        let (status, _) = self.setup.edit_usage_unit(kuvo_setup::activity_card::UNIT, value.clone(), None).await?;
        if status == 202 {
            *self.pending_card.lock().expect("pending card") = Some(value);
        }
        Ok(())
    }
    /// Whether bots may be suggested, and what's kept of those that were. None while that can't be
    /// read.
    pub fn bot_suggestions(&self) -> Option<kuvo_setup::bot_suggestions::Suggestions> {
        let settings = self.read(self.shared().as_ref()).ok()?;
        match settings.units.get(kuvo_setup::bot_suggestions::UNIT) {
            Some(unit) => serde_json::from_value(unit.value.clone()).ok(),
            None => Some(Default::default()),
        }
    }

    /// Keeps that for all their computers. Whether it's so already: false while it's on its way to
    /// the main computer.
    pub async fn set_bot_suggestions(&self, before: &kuvo_setup::bot_suggestions::Suggestions, now: &kuvo_setup::bot_suggestions::Suggestions) -> Result<bool, Refusal> {
        use kuvo_setup::bot_suggestions::UNIT;
        // A slow suggestion must not overwrite a switch or refusal from another conversation.
        let shared = self.shared();
        let settings = self.read(shared.as_ref())?;
        let previous = settings.units.get(UNIT);
        let stale = || Refusal::new(StatusCode::CONFLICT, "Suggestions changed. Try again.");
        if previous.map(|unit| unit.value.clone()).unwrap_or_else(|| json!(kuvo_setup::bot_suggestions::Suggestions::default())) != json!(before) {
            return Err(stale());
        }
        if shared.is_none() {
            let based = previous.map(|unit| unit.stamp.version());
            let saved = self.route(Some(json!({ UNIT: now, "based": { UNIT: based } })), false).await?;
            if saved.get("stale").is_some() { return Err(stale()); }
            return Ok(true);
        }
        let (status, _) = self.setup.edit_usage_unit(UNIT, json!(now), shared).await?;
        Ok(status == 200)
    }
    /// Only accepted preferences drive archival, never an optimistic proposal.
    pub fn auto_archive(&self) -> (Option<u64>, bool) {
        self.auto_archive_kept().unwrap_or_default()
    }

    /// The same, and none while they can't be read.
    pub fn auto_archive_kept(&self) -> Option<(Option<u64>, bool)> {
        let settings = self.read(self.shared().as_ref()).ok()?;
        Some((
            settings.units.get(kuvo_setup::auto_archive::DAYS).and_then(|unit| unit.value.as_u64())
                .filter(|days| matches!(*days, 7 | 14 | 30 | 90)),
            settings.units.get(kuvo_setup::auto_archive::MERGED).is_some_and(|unit| unit.value == true),
        ))
    }

    /// Only saved (or main-computer accepted) caps enforce a pause.
    pub fn pause_caps(&self) -> Option<super::caps::Caps> {
        self.read_pause_caps().ok()
    }

    /// Missing unit means the user hasn't set any caps; an unreadable settings file doesn't.
    pub(super) fn read_pause_caps(&self) -> Result<super::caps::Caps, Refusal> {
        let settings = self.read(self.shared().as_ref())?;
        match settings.units.get("pauseCaps") {
            Some(unit) => serde_json::from_value(unit.value.clone()).map_err(internal),
            None => Ok(Default::default()),
        }
    }

    pub(super) fn setup_handle(&self) -> kuvo_setup::SetupHandle {
        self.setup.clone()
    }

    pub(super) fn ring_pins(&self) -> Result<(Map<String, Value>, Option<String>), Refusal> {
        Ok(Self::ring_pins_in(&self.read(self.shared().as_ref())?))
    }

    fn ring_pins_in(settings: &Settings) -> (Map<String, Value>, Option<String>) {
        settings.units.get(kuvo_setup::ring_pins::UNIT).map_or_else(
            || (Map::new(), None),
            |unit| (unit.value.as_object().cloned().unwrap_or_default(), Some(unit.stamp.version())),
        )
    }

    pub(super) async fn set_ring_pin(
        &self,
        agent: &str,
        row: Option<&str>,
        based: &Value,
    ) -> Result<Option<Value>, Refusal> {
        let shared = self.shared();
        let (mut pins, version) = Self::ring_pins_in(&self.read(shared.as_ref())?);
        if *based != json!(version) {
            return Err(stale_ring_pins());
        }
        if pins.get(agent).and_then(Value::as_str) == row {
            return Ok(None);
        }
        if let Some(row) = row {
            pins.insert(agent.to_owned(), json!(row));
        } else {
            pins.shift_remove(agent);
        }
        let unit = kuvo_setup::ring_pins::UNIT;
        let pins = Value::Object(pins);
        if let Some(shared) = shared {
            let (status, receipt) = self.setup.edit_usage_unit(unit, pins, Some(shared)).await?;
            return Ok((status == 202).then_some(receipt));
        }
        let answer = self.route(Some(json!({unit:pins,"based":{unit:based}})), false).await?;
        if answer["data"]["stale"].as_array().is_some_and(|parts| parts.iter().any(|part| part == unit)) {
            return Err(stale_ring_pins());
        }
        Ok(None)
    }

    /// Return the main computer's accepted version so the next field can be saved against it.
    async fn save_caps(&self, caps: super::caps::Caps, based: &Value) -> Result<Value, Refusal> {
        if !caps.valid() && self.shared().is_some_and(|s| !s.primary) {
            return Err(bad("These caps couldn’t be saved."));
        }
        self.save_parts(Map::from_iter([("pauseCaps".to_owned(), json!(caps))]), &json!({"pauseCaps": based}), false).await?
            .ok_or_else(|| Refusal::new(StatusCode::CONFLICT, "Usage caps changed. Read them again."))
    }

    /// Keeps these settings, each whole and all of them or none, on the setup's main computer from
    /// any of its computers. None: one of them isn't as `based` has it any more. With `later` (an
    /// agent's change) one the main computer doesn't answer for is made once it has it; a person's
    /// is taken back, and refused with its name.
    pub(crate) async fn save_parts(&self, parts: Map<String, Value>, based: &Value, later: bool) -> Result<Option<Value>, Refusal> {
        use kuvo_setup::Settled;
        let Some(shared) = self.shared().filter(|s| !s.primary) else {
            let mut body = parts;
            body.insert("based".into(), based.clone());
            let answer = self.write(Some(Value::Object(body)), Write::Together).await?;
            return Ok(answer["data"].get("stale").is_none().then_some(answer));
        };
        let version = |settings: &Settings, part: &str| json!(settings.units.get(part).map(|unit| unit.stamp.version()));
        let read = self.read(Some(&shared))?;
        if parts.keys().any(|part| version(&read, part) != based[part]) {
            return Ok(None);
        }
        let mut setup = self.setup.clone();
        let (id, main) = (shared.id.clone(), setup.main_name());
        let until = tokio::time::Instant::now() + MAIN_ANSWERS;
        let refused = |status, message: String| Err(Refusal::new(status, message));
        // (`sent`: it's kept to send on, or made there already.)
        let sent = |message: String| Err(Refusal::json(StatusCode::CONFLICT, json!({"message": message, "sent": true})));
        match setup.settle_usage_units(parts.clone(), shared, MAIN_ANSWERS, later).await? {
            Settled::Kept => {}
            Settled::Changed => return Ok(None),
            Settled::Older => return refused(StatusCode::CONFLICT, kuvo_peers::needs_newer_kuvo(&main, "change this from here")),
            Settled::Away => return refused(StatusCode::SERVICE_UNAVAILABLE, format!("Can’t reach {main}, so this wasn’t changed. Try again when {main} is on.")),
            Settled::Unanswered if later => return sent("Sent to your main computer. Kuvo couldn’t confirm the change yet.".into()),
            Settled::Unanswered => return refused(StatusCode::SERVICE_UNAVAILABLE, format!("{main} didn’t answer, so this may not have changed. Try again when {main} is on.")),
        }
        // Its copy follows its answer.
        let copied = async {
            loop {
                let Some(current) = setup.usage_setup().filter(|s| s.id == id) else { return Ok(None) };
                let now = self.read(Some(&current))?;
                if parts.iter().all(|(part, wanted)| {
                    version(&now, part) != based[part] || now.units.get(part).is_some_and(|unit| unit.value == *wanted)
                }) {
                    return self.route(None, false).await.map(Some);
                }
                if !setup.changed().await {
                    return Ok(None);
                }
            }
        };
        match tokio::time::timeout_at(until, copied).await {
            Ok(answer) => answer,
            Err(_) => sent(format!("{main} has the change. This computer hasn’t heard it back yet.")),
        }
    }

    /// An app's change to these settings (`parts`, each whole, over `based` where it says).
    async fn put(&self, body: Value) -> Result<Value, Refusal> {
        let Some(shared) = self.shared().filter(|s| !s.primary) else {
            return self.route(Some(body), false).await;
        };
        let settings = self.read(Some(&shared))?;
        let (mut parts, mut based) = (Map::new(), Map::new());
        for (name, mut value) in self.asked(&settings, &body, false)? {
            let previous = settings.units.get(&name);
            if let Some(previous) = previous {
                value = preserving(&name, value, &previous.value, &body["knows"]);
            }
            let version = json!(previous.map(|unit| unit.stamp.version()));
            based.insert(name.clone(), body["based"].get(&name).cloned().unwrap_or(version));
            if previous.is_none_or(|previous| previous.value != value) {
                parts.insert(name, value);
            }
        }
        if parts.is_empty() {
            return self.route(None, false).await;
        }
        let names: Vec<_> = parts.keys().cloned().collect();
        if let Some(answer) = self.save_parts(parts, &Value::Object(based), false).await? {
            return Ok(answer);
        }
        let mut answer = self.route(None, false).await?;
        answer["data"]["stale"] = json!(names);
        Ok(answer)
    }

    pub fn codex_fallback(&self) -> (Option<String>, bool) {
        let shared = self.shared();
        self.read(shared.as_ref())
            .ok()
            .and_then(|settings| {
                settings
                    .units
                    .get("codexFallback")
                    .map(|unit| (unit.value.as_str().map(str::to_owned), true))
            })
            .unwrap_or_default()
    }
    pub async fn set_codex_fallback(&self, value: Value) -> Result<Value, Refusal> {
        self.put(json!({"codexFallback":value})).await
    }
    fn shared(&self) -> Option<kuvo_setup::UsageSetup> {
        self.setup.usage_setup()
    }
    fn disk(&self) -> Result<Option<Value>, Refusal> {
        let text = match std::fs::read_to_string(&self.file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(unreadable_usage_settings()),
        };
        let value: Value = serde_json::from_str(&text).map_err(|_| unreadable_usage_settings())?;
        if value["kuvo"].as_u64().is_some_and(|v| v > 1) {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "Usage settings format is unsupported.",
            ));
        }
        Ok(Some(value))
    }
    fn read(&self, shared: Option<&kuvo_setup::UsageSetup>) -> Result<Settings, Refusal> {
        if let Some(shared) = shared.filter(|s| s.sequence != 0) {
            return Ok(Settings::from_saved(&shared.value, usize::MAX));
        }
        let Some(value) = self.disk()? else {
            return Ok(Settings::default());
        };
        if let Some(shared) = shared
            && !kuvo_setup::ring_pins::settings_scope_matches(&value, &shared.id)
        {
            return Ok(Settings::default());
        }
        let mut settings = Settings::from_saved(&value, 20);
        if !settings.units.contains_key("codexFallback")
            && let Some(fallback) = value["codex"].get("fallback")
        {
            let fallback = if fallback == "" {
                Value::Null
            } else {
                fallback.clone()
            };
            if let Some(value) = checked("codexFallback", &fallback) {
                let v = std::fs::metadata(&self.file)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_millis() as u64);
                settings.units.insert(
                    "codexFallback".into(),
                    Unit {
                        value,
                        stamp: Stamp {
                            v,
                            by: String::new(),
                            imported: true,
                        },
                    },
                );
            }
        }
        Ok(settings)
    }
    async fn save(
        &self,
        settings: &Settings,
        shared: Option<kuvo_setup::UsageSetup>,
    ) -> Result<Option<Value>, Refusal> {
        if let Some(shared) = shared {
            return self
                .setup
                .save_usage(shared.id, shared.epoch, shared.sequence, json!(settings))
                .await
                .map(Some);
        }
        let mut data = json!(settings);
        data["kuvo"] = json!(1);
        // A missing or not-yet-known setup is not a confirmed detachment.
        // Preserve the original file's marker; adopt an unmarked file only
        // when we know there is no setup, or through an accepted shared save.
        let marker = self
            .disk()?
            .and_then(|old| {
                old.get("setup")
                    .filter(|v| v.is_null() || v.is_string())
                    .cloned()
            })
            .or_else(|| self.setup.link_id().is_some().then_some(Value::Null));
        if let Some(marker) = marker {
            data["setup"] = marker;
        }
        if let Some(unit) = settings.units.get("codexFallback") {
            data["codex"] = json!({"fallback":unit.value});
        }
        kuvo_store::files::write_secret(&self.file, &serde_json::to_vec(&data).map_err(internal)?)
            .map_err(internal)?;
        Ok(None)
    }
    pub(super) async fn route(&self, body: Option<Value>, import: bool) -> Result<Value, Refusal> {
        self.write(body, if import { Write::Import } else { Write::EachAlone }).await
    }

    /// The settings `body` asks for, each as it would be kept.
    fn asked(&self, settings: &Settings, body: &Value, import: bool) -> Result<Vec<(String, Value)>, Refusal> {
        let parts = body.as_object().ok_or_else(|| {
            bad(if import {
                "Say what the settings were."
            } else {
                "Say which settings change, each whole."
            })
        })?;
        let mut changes = vec![];
        for (name, value) in parts {
            if ["based", "knows"].contains(&name.as_str()) && !import {
                continue;
            }
            if import && (settings.units.contains_key(name) || name == kuvo_setup::ring_pins::UNIT) {
                continue;
            }
            if !PARTS.contains(&name.as_str()) {
                if import {
                    continue;
                }
                return Err(bad(&format!("There's no usage setting called {name}.")));
            }
            if !import && name == kuvo_setup::ring_pins::UNIT && body["based"].get(name).is_none() {
                return Err(bad("Read the usage card before changing its ring."));
            }
            if name == "codexFallback"
                && !value.is_null()
                && !fallback_allowed(
                    value,
                    self.file.parent().map(|p| p.join("pricing")).as_deref(),
                )
            {
                if import {
                    continue;
                }
                return Err(bad(
                    "This model's prices aren't available now. Choose another model or None.",
                ));
            }
            let Some(value) = checked(name, value) else {
                if import {
                    continue;
                }
                return Err(bad(&format!("That isn't a {name} setting.")));
            };
            changes.push((name.clone(), value));
        }
        Ok(changes)
    }

    async fn write(&self, body: Option<Value>, how: Write) -> Result<Value, Refusal> {
        let import = how == Write::Import;
        let _gate = self.gate.lock().await;
        let shared = self.shared();
        let mut settings = self.read(shared.as_ref())?;
        let mut extra = Map::new();
        let mut caps_changed = false;
        if let Some(body) = body {
            if shared.as_ref().is_some_and(|s| !s.primary) {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "Your main computer has these settings already.",
                ));
            }
            let changes = if !import || !settings.imported { self.asked(&settings, &body, import)? } else { vec![] };
            let mut stale = vec![];
            let mut changed = vec![];
            let now = kuvo_store::now_ms_u64();
            let mut highest = settings
                .units
                .values()
                .filter(|u| !u.stamp.imported)
                .map(|u| u.stamp.v)
                .max()
                .unwrap_or(0);
            let by = self.setup.link_id().unwrap_or_else(|| self.unnamed.clone());
            for (name, mut value) in changes {
                if let Some(previous) = settings.units.get(&name) {
                    if let Some(based) = body["based"].get(&name)
                        && *based != json!(previous.stamp.version())
                    {
                        stale.push(name);
                        continue;
                    }
                    value = preserving(&name, value, &previous.value, &body["knows"]);
                    if !previous.stamp.imported && previous.value == value {
                        continue;
                    }
                } else if body["based"].get(&name).is_some_and(|v| !v.is_null()) {
                    stale.push(name);
                    continue;
                }
                highest = now.max(highest.saturating_add(1));
                settings.units.insert(
                    name.clone(),
                    Unit {
                        value,
                        stamp: Stamp {
                            v: if import { now } else { highest },
                            by: by.clone(),
                            imported: import,
                        },
                    },
                );
                changed.push(name);
            }
            if how == Write::Together && !stale.is_empty() {
                settings = self.read(shared.as_ref())?;
                changed.clear();
            }
            let save = !changed.is_empty() || import && !settings.imported;
            // In a shared setup the setup view's update wakes it once; here only the local file does.
            caps_changed = shared.is_none() && changed.iter().any(|name| matches!(name.as_str(), "pauseCaps" | kuvo_setup::bot_suggestions::UNIT));
            if import {
                settings.imported = true;
                extra.insert("took".into(), json!(changed));
            }
            if !stale.is_empty() {
                extra.insert("stale".into(), json!(stale));
            }
            if save && let Some(receipt) = self.save(&settings, shared).await? {
                extra.insert("save".into(), receipt);
            }
        }
        if caps_changed {
            self.changes.send_modify(|n| *n = n.wrapping_add(1));
        }
        extra.insert(
            "settings".into(),
            json!(
                settings
                    .units
                    .iter()
                    .filter(|(n, _)| PARTS.contains(&n.as_str()))
                    .map(|(n, u)| (n, &u.value))
                    .collect::<BTreeMap<_, _>>()
            ),
        );
        extra.insert(
            "versions".into(),
            json!(
                settings
                    .units
                    .iter()
                    .filter(|(n, _)| PARTS.contains(&n.as_str()))
                    .map(|(n, u)| (n, u.stamp.version()))
                    .collect::<BTreeMap<_, _>>()
            ),
        );
        // A card edits just one account and one window. Older computers omit this
        // projection, so clients can still show usage without offering a write.
        let caps = settings.units.get("pauseCaps")
            .map(|unit| serde_json::from_value::<super::caps::Caps>(unit.value.clone()))
            .transpose().map_err(internal)?.unwrap_or_default();
        extra.insert("accountCaps".into(), json!({
            "based":extra["versions"]["pauseCaps"], "default":caps.default, "accounts":caps.accounts
        }));
        extra.insert("imported".into(), json!(settings.imported));
        extra.insert(
            "notificationAvailability".into(),
            notification_availability(),
        );
        Ok(json!({"data":extra}))
    }
}
fn fallback_allowed(value: &Value, folder: Option<&std::path::Path>) -> bool {
    let Some(model) = value.as_str() else {
        return false;
    };
    super::pricing::Pricing::load(folder)
        .ok()
        .is_some_and(|pricing| pricing.fallback_rates(model, "codex").is_some())
}

fn stale_ring_pins() -> Refusal {
    Refusal::new(StatusCode::CONFLICT, "The account shown on the ring changed. Read the usage card and try again.")
}

fn bad(message: &str) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, message)
}
fn unreadable_usage_settings() -> Refusal {
    Refusal::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Usage settings couldn’t be read.",
    )
}
fn internal(error: impl std::fmt::Display) -> Refusal {
    Refusal::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Usage settings: {error}"),
    )
}

macro_rules! spec {
    ($name:ident,$method:literal,$path:literal,$body:ty,$shape:expr) => {
        struct $name;
        impl RouteSpec for $name {
            type Body = $body;
            const ROUTE: &'static Route = &Route {
                relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
                paths: &[],
                method: $method,
                path: $path,
                feature: "usage.settings",
                answers: &[(200, &Shape::Primitive(Primitive::Any))],
                body: $shape,
            };
        }
        impl JsonStatus<200> for $name {
            type Body = Value;
        }
    };
}
spec!(Get, "GET", "kuvo/agents/api/kuvo/usage/settings", (), None);
spec!(
    Put,
    "PUT",
    "kuvo/agents/api/kuvo/usage/settings",
    Value,
    Some(&Shape::Primitive(Primitive::Any))
);
spec!(
    Import,
    "POST",
    "kuvo/agents/api/kuvo/usage/settings/import",
    Value,
    Some(&Shape::Primitive(Primitive::Any))
);
/// Optional conversation editor on the existing versioned settings route. A bot ID
/// outlives the particular session that runs it. Clients send only the changed window.
/// `session` is the one its card is open on, whose plan the rows' meters are: a bot's caps are
/// its own, but its plan is the session's. A session named is its own.
fn conversation_query(path: &str) -> Result<Option<(String, Option<String>)>, Refusal> {
    let Some((_, query)) = path.split_once('?') else { return Ok(None); };
    let named = |name: &str| form_urlencoded::parse(query.as_bytes()).find(|(k,_)|k == name).map(|(_, value)| value.into_owned());
    let Some(conversation) = named("conversation") else {
        return Ok(None);
    };
    if !id(&conversation, 200) || !conversation.starts_with("ses_") && !conversation.starts_with("bot_") {
        return Err(bad("Name a bot or session."));
    }
    let session = if conversation.starts_with("ses_") { Some(conversation.clone()) } else { named("session") };
    if session.as_ref().is_some_and(|session| !id(session, 200) || !session.starts_with("ses_")) {
        return Err(bad("Name the bot’s session."));
    }
    Ok(Some((conversation, session)))
}

pub type MetersRead = std::pin::Pin<Box<dyn Future<Output = Option<Vec<kuvo_engine::PlanMeter>>> + Send>>;

/// What a conversation's caps are shown with that isn't in the settings.
#[derive(Clone)]
pub struct CapFacts {
    /// A session's plan as its caps meet it; none where it isn't known here.
    pub meters: Arc<dyn Fn(String) -> MetersRead + Send + Sync>,
}

async fn shown_conversation(facts: Option<&CapFacts>, answer: &mut Value, conversation: &str, session: Option<String>) {
    let caps = serde_json::from_value::<super::caps::Caps>(answer["data"]["settings"]["pauseCaps"].clone()).unwrap_or_default();
    let threshold = caps.conversations.get(conversation).cloned().unwrap_or_default();
    let can = json!(true);
    let mut rows = super::caps::rows("cap-conversation-", &threshold, Some(&caps.default), &can, &answer["data"]["versions"]["pauseCaps"]);
    let meters = match (facts, session) {
        (Some(facts), Some(session)) => (facts.meters)(session).await,
        _ => None,
    };
    super::caps::metered(&mut rows, conversation, meters.as_deref());
    let own = (threshold.session.is_some() || threshold.weekly.is_some())
        .then(|| if conversation.starts_with("bot_") { "This bot’s own" } else { "This session’s own" });
    answer["data"]["conversationCaps"] = json!({
        "id":conversation, "rows":rows, "can":can, "based":answer["data"]["versions"]["pauseCaps"],
        "own":own, "follow":own.map(|_| "Follow Settings")
    });
}

pub fn register(routes: &mut Registry, service: Service, facts: Option<CapFacts>) {
    let read = (service.clone(), facts.clone());
    routes.register::<Get, _, _>(Access::Any, move |call| {
        let (service, facts) = read.clone();
        async move {
            let mut answer = service.route(None, false).await?;
            if let Some((conversation, session)) = conversation_query(&call.request.path)? {
                shown_conversation(facts.as_ref(), &mut answer, &conversation, session).await;
            }
            Ok(RouteReply::json::<200>(answer))
        }
    });
    let put = (service.clone(), facts);
    routes.register::<Put, _, _>(Access::Any, move |call| {
        let (service, facts) = put.clone();
        async move {
            if call.body.get(kuvo_setup::ring_pins::UNIT).is_some() {
                return Err(bad("Choose the account from the usage card."));
            }
            if let Some(edit) = call.body.get("accountCap") {
                let account = edit["account"].as_str().filter(|id| !id.is_empty()).ok_or_else(|| bad("Choose an account."))?;
                let percent = edit["percent"].as_u64().filter(|p| *p <= 95 && *p % 5 == 0)
                    .ok_or_else(|| bad("Choose a multiple of 5% or turn the cap off."))?;
                let based = edit.get("based").ok_or_else(|| bad("Send the cap’s version as read."))?;
                let read = service.route(None, false).await?;
                if *based != read["data"]["versions"]["pauseCaps"] {
                    return Err(Refusal::new(StatusCode::CONFLICT, "Usage caps changed. Read them again."));
                }
                let mut caps = read["data"]["settings"].get("pauseCaps").cloned()
                    .map(serde_json::from_value::<super::caps::Caps>).transpose().map_err(internal)?.unwrap_or_default();
                let entry = caps.accounts.entry(account.to_owned()).or_default();
                match edit["minutes"].as_u64() {
                    Some(300) => entry.session = Some(percent as u8),
                    Some(10080) => entry.weekly = Some(percent as u8),
                    _ => return Err(bad("Choose the window to cap.")),
                }
                return service.save_caps(caps, based).await.map(RouteReply::json::<200>);
            }
            if let Some((conversation, session)) = conversation_query(&call.request.path)? {
                let read = service.route(None, false).await?;
                let based = call.body.get("based").ok_or_else(|| bad("Send the cap’s version as read."))?;
                if *based != read["data"]["versions"]["pauseCaps"] {
                    return Err(Refusal::new(StatusCode::CONFLICT, "Usage caps changed. Read them again."));
                }
                let mut caps = serde_json::from_value::<super::caps::Caps>(read["data"]["settings"]["pauseCaps"].clone()).unwrap_or_default();
                let t = caps.conversations.entry(conversation.clone()).or_default();
                if call.body["follow"] == true {
                    // (Follow Settings: both windows at once.)
                    *t = super::caps::Thresholds::default();
                } else {
                    // Typed: empty follows Settings, 0 or "off" turns it off ("inherit", the first
                    // choice's name for following, is read the same as empty).
                    let value = match call.body["value"].as_str() {
                        Some("inherit") => None,
                        Some(text) => super::caps::parse(text).map_err(bad)?,
                        None => return Err(bad(super::caps::REFUSED)),
                    };
                    match call.body["window"].as_str() {
                        Some("session") => t.session = value,
                        Some("weekly") => t.weekly = value,
                        _ => return Err(bad("Choose the window to cap.")),
                    }
                }
                if t.session.is_none() && t.weekly.is_none() { caps.conversations.remove(&conversation); }
                let mut answer = service.save_caps(caps, based).await?;
                shown_conversation(facts.as_ref(), &mut answer, &conversation, session).await;
                return Ok(RouteReply::json::<200>(answer));
            }
            service.put(call.body).await.map(RouteReply::json::<200>)
        }
    });
    routes.register::<Import, _, _>(Access::Any, move |call| {
        let service = service.clone();
        async move {
            service
                .route(Some(call.body), true)
                .await
                .map(RouteReply::json::<200>)
        }
    });
}

impl Service {
    /// Recheck at the forwarding computer, including retained and peer facts.
    pub(super) fn notice_delivery(&self, milestone: Milestone) -> Option<Delivery> {
        shared_delivery(self.shared().as_ref(), milestone)
    }

    /// None means the metric is not visible. Some(empty) means it is visible
    /// but its alerts are off; that must not consume an unannounced crossing.
    pub fn notification_milestones(
        &self,
        service: &str,
        notice_card: Option<&str>,
        window: &super::readings::Window,
    ) -> Option<std::collections::BTreeSet<super::readings::Milestone>> {
        use super::readings::Milestone::*;
        let shared = self.shared();
        let Ok(settings) = self.read(shared.as_ref()) else {
            return Default::default();
        };
        let metric = metric_name(service, window);
        let exact = notice_card.filter(|candidate| {
            let in_list = |value: &Value| {
                value
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(*candidate)))
            };
            settings
                .units
                .get("providers")
                .is_some_and(|p| in_list(&p.value["known"]) || in_list(&p.value["enabled"]))
                || settings.units.get("layout").is_some_and(|layout| {
                    let v = &layout.value;
                    in_list(&v["providerOrder"])
                        || v["metricOrder"]
                            .as_object()
                            .is_some_and(|m| m.contains_key(*candidate))
                        || ["placed", "seeded"].into_iter().any(|key| {
                            v[key]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .any(|id| {
                                    id.split_once('.')
                                        .is_some_and(|(card, _)| card == *candidate)
                                })
                        })
                })
        });
        let enabled = |card: &str| {
            settings.units.get("providers").is_none_or(|p| {
                !p.value["known"]
                    .as_array()
                    .is_some_and(|l| l.contains(&json!(card)))
                    || p.value["enabled"]
                        .as_array()
                        .is_some_and(|l| l.contains(&json!(card)))
            })
        };
        let visible = if let Some(layout) = settings.units.get("layout") {
            layout.value["placed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|id| {
                    id.split_once('.').is_some_and(|(card, m)| {
                        exact.map_or_else(
                            || card.split('@').next() == Some(service),
                            |wanted| card == wanted,
                        ) && m == metric
                            && enabled(card)
                    })
                })
        } else {
            let defaults = [
                "antigravity.geminiPro",
                "antigravity.geminiWeekly",
                "antigravity.argonWeekly",
                "antigravity.claude",
                "antigravity.claudeWeekly",
                "claude.session",
                "claude.weekly",
                "claude.fable",
                "claude.extra",
                "codex.session",
                "codex.weekly",
                "codex.spark",
                "codex.sparkWeekly",
                "cursor.usage",
                "cursor.auto",
                "cursor.api",
                "cursor.grokBot",
                "cursor.onDemand",
                "copilot.premium",
                "copilot.chat",
                "copilot.completions",
                "grok.weekly",
                "ollama.session",
                "ollama.weekly",
                "ollama.monthly",
                "opencode.session",
                "opencode.weekly",
                "opencode.monthly",
                "openrouter.credits",
                "openrouter.keyLimit",
                "zai.session",
                "zai.weekly",
                "zai.webSearches",
            ];
            enabled(exact.unwrap_or(service))
                && defaults.contains(&format!("{service}.{metric}").as_str())
        };
        if !visible {
            return Default::default();
        }
        Some(
            [UnderTenPercent]
                .into_iter()
                .filter(|&m| match shared_delivery(shared.as_ref(), m) {
                    Some(mode) => mode != Delivery::Never,
                    None => settings.units.get("notifications")
                        .is_some_and(|unit| unit.value[usage_notices::UNDER_TEN] == true),
                })
                .collect(),
        )
    }
}

fn metric_name<'a>(service: &str, window: &'a super::readings::Window) -> &'a str {
    let spark = service == "codex"
        && window
            .model
            .as_deref()
            .unwrap_or(&window.id)
            .to_ascii_lowercase()
            .contains("spark");
    match (service, window.id.as_str()) {
        ("codex", id) if spark => {
            if id.ends_with("secondary") {
                "sparkWeekly"
            } else {
                "spark"
            }
        }
        ("claude", "five_hour") | ("codex", "primary") | ("opencode", "rolling") => "session",
        ("claude", "seven_day") | ("codex", "secondary") => "weekly",
        ("claude", "seven_day_fable") => "fable",
        ("claude", "seven_day_opus") => "opus",
        ("claude", "seven_day_sonnet") => "sonnet",
        ("antigravity", "gemini-5h") => "geminiPro",
        ("antigravity", "gemini-weekly") => "geminiWeekly",
        ("antigravity", "argon-weekly") => "argonWeekly",
        ("antigravity", "3p-5h") => "claude",
        ("antigravity", "3p-weekly") => "claudeWeekly",
        ("cursor", "total" | "included") => "usage",
        ("cursor", "on_demand") => "onDemand",
        ("cursor", "grok_bot") => "grokBot",
        ("copilot", "premium_interactions") => "premium",
        ("openrouter", "key") => "keyLimit",
        ("zai", "web_search") => "webSearches",
        ("zai", "window_10080") => "weekly",
        _ => &window.id,
    }
}

#[cfg(test)]
mod notice_card_tests {
    use super::*;
    use crate::usage::readings::{Source, Window};

    #[tokio::test]
    async fn an_unreadable_usage_settings_file_is_a_plain_warning() {
        use http_body_util::BodyExt;
        let home = tempfile::tempdir().unwrap();
        let setup = kuvo_setup::SetupRuntime::prepare(home.path(), "Fixture".into(), false, None)
            .await
            .unwrap()
            .start(None)
            .unwrap();
        let file = home.path().join("agents/usage/settings.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{not json").unwrap();
        let service = Service::new(home.path().to_owned(), setup.handle());
        let error = service.route(None, false).await.unwrap_err();
        assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = error.reply().body.collect().await.unwrap().to_bytes();
        let answer: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(answer["message"], "Usage settings couldn’t be read.");
    }

    #[test]
    fn window_aliases_name_the_configured_meter() {
        for (service, id, model, expected) in [
            ("codex", "primary", Some("GPT-5.3-Codex-Spark"), "spark"),
            (
                "codex",
                "secondary",
                Some("GPT-5.3-Codex-Spark"),
                "sparkWeekly",
            ),
            ("antigravity", "gemini-5h", None, "geminiPro"),
            ("antigravity", "gemini-weekly", None, "geminiWeekly"),
            ("antigravity", "argon-weekly", None, "argonWeekly"),
            ("antigravity", "3p-5h", None, "claude"),
            ("antigravity", "3p-weekly", None, "claudeWeekly"),
        ] {
            let window = Window {
                id: id.into(),
                model: model.map(str::to_owned),
                name: None,
                used: 0.5,
                minutes: None,
                resets_at: None,
                amount: None,
                read: 1,
                source: Source::Usage,
            };
            assert_eq!(metric_name(service, &window), expected);
        }
    }
}
