//! SQL reduces the period to grouped session, provider/model, and computer
//! rows; opening Insights never materialises all of its calls in memory.
use super::*;
#[path = "insight_peer_summary.rs"]
pub(super) mod remote;
pub(super) use kuvo_engine::model_name::{capital, model_name};

/// The days it can be asked for: today, or the last 7, 30 or 90 with today.
pub(super) const PERIODS: [i32; 4] = [1, 7, 30, 90];
pub(super) const PERIOD_WORDS: &str = "Choose a 1, 7, 30 or 90 day period.";

pub(super) struct Kept {
    until: i64,
    revision: u64,
    value: Value,
}
/// A bounded snapshot of the last usable summary, separate from the busy index.
/// It is bound to the admitted computer set. The next read checks the committed index,
/// even while the transcript and native usage readers are still catching up.
#[derive(Clone, Deserialize, Serialize)]
struct Snapshot {
    at: i64,
    data: Value,
}
/// Each in a file of its own under `folder`, by its query's key: the latest of those asked for.
pub(super) struct KeptSummaries { folder: PathBuf, kept: BTreeMap<String, Snapshot> }
impl KeptSummaries {
    const FOLDER: &str = "agents/usage/answers";
    fn load(home: &Path) -> Self {
        let folder = home.join(Self::FOLDER);
        let kept = std::fs::read_dir(&folder).into_iter().flatten().flatten().filter_map(|file| {
            let (path, text) = (file.path(), kuvo_store::files::text_of(&file.path())?);
            Some((path.file_name()?.to_str()?.strip_suffix(".json")?.to_owned(), serde_json::from_str(&text).ok()?))
        }).collect();
        Self { folder, kept }
    }
    fn file(&self, key: &str) -> PathBuf { self.folder.join(format!("{key}.json")) }
    fn previous(&self, key: &str) -> Option<Value> {
        let found = self.kept.get(key)?;
        if found.data["data"]["state"] == "loading" {
            return None;
        }
        let mut answer = found.data.clone();
        if answer["data"]["asOf"].is_null() {
            answer["data"]["asOf"] = json!(found.at);
        }
        // (One that was still counting is no count to wait for.)
        if answer["data"]["settling"] != true {
            answer["data"]["madeAt"] = json!(found.at);
        }
        answer["data"]["settling"] = json!(true);
        Some(answer)
    }
    /// What's to be written, and the files that go.
    fn keep(&mut self, key: String, now: i64, answer: &Value) -> Option<(PathBuf, Snapshot, Vec<PathBuf>)> {
        if let Some(old) = self.kept.get_mut(&key)
            && (old.at > now || old.data == *answer)
        {
            // (Counted again with the same result: as new as this count, but nothing to write.)
            old.at = old.at.max(now);
            return None;
        }
        let (file, snapshot) = (self.file(&key), Snapshot { at: now, data: answer.clone() });
        self.kept.insert(key, snapshot.clone());
        let mut old = Vec::new();
        while self.kept.len() > 24 {
            let Some(oldest) = self
                .kept
                .iter()
                .min_by_key(|(_, snapshot)| snapshot.at)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.kept.remove(&oldest);
            old.push(self.file(&oldest));
        }
        Some((file, snapshot, old))
    }
}
const SUMS: &str = "COALESCE(SUM(cost),0),COALESCE(SUM(processed),0),COALESCE(SUM(cache_read),0),COALESCE(SUM(input),0)+COALESCE(SUM(cache_read),0)+COALESCE(SUM(cache_write),0),COALESCE(SUM(unpriced) FILTER(WHERE human=0),0),COALESCE(SUM(partial) FILTER(WHERE human=0),0)";
fn sums(row: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Sums> {
    Ok(Sums {
        cost: row.get(i)?,
        tokens: row.get(i + 1)?,
        cached: row.get(i + 2)?,
        input: row.get(i + 3)?,
        unpriced: row.get(i + 4)?,
        partial: row.get(i + 5)?,
    })
}
fn provider_name(id: &str) -> String {
    let base = id.split('@').next().unwrap_or(id);
    match base {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "cursor" => "Grok Build",
        "grok" => "Grok",
        "antigravity" => "Antigravity",
        "opencode" => "OpenCode",
        "opencode-go" => "OpenCode Go",
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "google" => "Google",
        "openrouter" => "OpenRouter",
        "github-copilot" | "copilot" => "GitHub Copilot",
        "xai" => "xAI",
        "zai" | "zai-coding-plan" => "Z.ai",
        "ollama" => "Ollama",
        "mistral" => "Mistral",
        "deepseek" => "DeepSeek",
        "engine" => "Kuvo",
        _ => {
            let name = base
                .split(['-', '_'])
                .filter(|s| !s.is_empty())
                .map(capital)
                .collect::<Vec<_>>()
                .join(" ");
            return if name.is_empty() {
                "Unknown".into()
            } else {
                name
            };
        }
    }
    .into()
}
#[derive(Clone, Serialize, Deserialize)]
struct SessionRow {
    id: String,
    bot: Option<String>,
    root: Option<String>,
    own: bool,
    sums: Sums,
}
#[derive(Default)]
struct Top {
    title: Option<String>,
    bot: Option<String>,
    own: bool,
    subagents: usize,
    sums: Sums,
}
fn measures(s: &Sums, overall: Option<f64>) -> Value {
    let mut row = s.measures();
    if s.rate()
        .zip(overall)
        .is_some_and(|(rate, overall)| rate <= overall - 0.15)
    {
        row["lowCache"] = json!(true);
    }
    row
}
fn title(t: Option<&str>) -> &str {
    t.filter(|s| !s.is_empty()).unwrap_or("Untitled session")
}
fn item(kind: &str, id: &str, name: &str, s: &Sums, overall: Option<f64>) -> Value {
    let mut row = measures(s, overall);
    row["kind"] = json!(kind);
    row["id"] = json!(id);
    row["name"] = json!(name);
    row
}
fn conversation(id: &str, top: &Top, alone: bool, overall: Option<f64>) -> Value {
    let mut row = item(
        "session",
        id,
        title(top.title.as_deref()),
        &top.sums,
        overall,
    );
    if top.own {
        row["note"] = json!("Own chat");
    } else if top.subagents != 0 {
        row["note"] = json!(format!(
            "{} subagent{}",
            top.subagents,
            if top.subagents == 1 { "" } else { "s" }
        ));
    } else if alone {
        row["note"] = json!("No bot");
    }
    row
}
fn rank_rows(mut rows: Vec<Value>, limit: Option<usize>) -> Vec<Value> {
    rows.sort_by(|a, b| {
        b["cost"]
            .as_f64()
            .unwrap_or_default()
            .total_cmp(&a["cost"].as_f64().unwrap_or_default())
            .then(b["tokens"].as_u64().cmp(&a["tokens"].as_u64()))
    });
    if let Some(limit) = limit {
        rows.truncate(limit);
    }
    rows
}
fn standouts(tops: &BTreeMap<String, Top>, overall: Option<f64>) -> Vec<Value> {
    let candidates = tops.iter().filter(|(_, top)| !top.own).collect::<Vec<_>>();
    if candidates.len() < 4 {
        return vec![];
    }
    let mut picked = BTreeSet::<String>::new();
    let mut result = vec![];
    let take = |id: &str, top: &Top, reason: &str, kind: &str| {
        let mut row = measures(&top.sums, overall);
        row["id"] = json!(id);
        row["name"] = json!(title(top.title.as_deref()));
        row["reason"] = json!(reason);
        row["kind"] = json!(kind);
        row
    };
    if let Some((id, top)) = candidates
        .iter()
        .max_by(|(_, a), (_, b)| a.sums.cost.total_cmp(&b.sums.cost))
        .filter(|(_, top)| top.sums.cost > 0.)
    {
        picked.insert((*id).clone());
        result.push(take(id, top, "Highest cost", "cost"));
    }
    let mut costs = candidates
        .iter()
        .map(|(_, t)| t.sums.cost)
        .collect::<Vec<_>>();
    costs.sort_by(f64::total_cmp);
    let middle = costs[costs.len() / 2];
    if let Some((id, top)) = candidates
        .iter()
        .filter(|(id, t)| {
            !picked.contains(*id)
                && t.sums.cost >= middle
                && t.sums
                    .rate()
                    .zip(overall)
                    .is_some_and(|(rate, overall)| rate <= overall - 0.15)
        })
        .min_by(|(_, a), (_, b)| {
            a.sums
                .rate()
                .unwrap_or(1.)
                .total_cmp(&b.sums.rate().unwrap_or(1.))
        })
    {
        picked.insert((*id).clone());
        result.push(take(id, top, "Low cache", "cache"));
    }
    if let Some((id, top)) = candidates
        .iter()
        .filter(|(id, t)| !picked.contains(*id) && t.subagents >= 3)
        .max_by(|(_, a), (_, b)| {
            a.subagents
                .cmp(&b.subagents)
                .then(a.sums.cost.total_cmp(&b.sums.cost))
        })
    {
        result.push(take(
            id,
            top,
            &format!("{} subagents", top.subagents),
            "subagents",
        ));
    }
    result
}
#[allow(clippy::too_many_arguments)]
fn where_summary(
    db: &Connection,
    keys: &[String],
    selected: &[String],
    params: &BTreeMap<String, String>,
    start: i64,
    now: i64,
    prior: i64,
    rollups: bool,
) -> Result<Filter> {
    use rusqlite::types::Value as Sql;
    let mut given = params.clone();
    given.remove("session");
    let mut filter = Filter::new(keys, selected, &given, start, now + 1);
    if let Some(session) = params.get("session").filter(|s| !s.is_empty()) {
        filter.values.push(Sql::Text(session.clone()));
        let n = filter.values.len();
        filter.clauses.push_str(&format!(
            " AND (event.session=?{n} OR event.root=?{n})"
        ));
    }
    if let Some(model) = params.get("model").filter(|s| !s.is_empty()) {
        let mut query=db.prepare(&format!("SELECT DISTINCT model FROM {} WHERE at>=? AND computer IN (SELECT value FROM json_each(?))", rollup::records(false, None, rollups)))?;
        let rows = query.query_map(params![prior, serde_json::to_string(selected)?], |row| {
            row.get::<_, Option<String>>(0)
        })?;
        let mut models = vec![];
        let mut null = false;
        for row in rows {
            let row = row?;
            if model_name(row.as_deref()).0 == *model {
                if let Some(id) = row {
                    models.push(id);
                } else {
                    null = true;
                }
            }
        }
        filter
            .values
            .push(Sql::Text(serde_json::to_string(&models)?));
        let n = filter.values.len();
        filter.clauses.push_str(&format!(
            " AND (event.model IN (SELECT value FROM json_each(?{n})){})",
            if null { " OR event.model IS NULL" } else { "" }
        ));
    }
    Ok(filter)
}
// Both the local reader and the owner of another computer's usage run
// these same queries. Rank and round only after combining their sums.
#[derive(Serialize, Deserialize)]
struct Groups {
    sessions: Vec<SessionRow>,
    models: Vec<(String, Option<String>, Sums)>,
    prior: Sums,
    calls: u64,
    trend: Vec<(f64, u64)>,
}

fn groups(db: &Connection, filter: &Filter, bounds: &[(String, i64)], now: i64, lined: bool, rollups: bool) -> Result<Groups> {
    let period = bounds.len() / 2;
    let start = bounds[period].1;
    let wh = &filter.clauses;
    let records = rollup::records(lined, None, rollups);
    let sessions = {
        let records = rollup::records(true, None, rollups);
        let mut query=db.prepare(&format!("SELECT session,MAX(bot),MAX(root),COALESCE(MAX(bot_own),0),{SUMS} FROM {records} WHERE {wh} GROUP BY session"))?;
        let rows = query.query_map(filter.args(), |r| {
            Ok(SessionRow {
                id: r.get(0)?,
                bot: r.get(1)?,
                root: r.get(2)?,
                own: r.get::<_, i64>(3)? != 0,
                sums: sums(r, 4)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let models = {
        let mut query=db.prepare(&format!("SELECT provider,model,{SUMS} FROM {records} WHERE {wh} AND human=0 GROUP BY provider,model"))?;
        let rows = query.query_map(filter.args(), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                sums(r, 2)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let prior_filter = filter.range(bounds[0].1, start);
    let (prior, calls) = db.query_row(
        &format!("SELECT {SUMS},COALESCE(SUM(n) FILTER(WHERE human=0),0) FROM {records} WHERE {wh}"),
        prior_filter.args(),
        |r| Ok((sums(r, 0)?, r.get::<_, u64>(6)?)),
    )?;
    let mut trend = vec![];
    {
        let records = rollup::records(lined, Some("event_time"), rollups);
        let mut query=db.prepare(&format!("SELECT COALESCE(SUM(cost),0),COALESCE(SUM(processed),0) FROM {records} WHERE {wh}"))?;
        for (i, (_, from)) in bounds.iter().enumerate().skip(period) {
            let until = bounds.get(i + 1).map_or(now + 1, |(_, at)| *at);
            let range = filter.range(*from, until);
            trend.push(query.query_row(range.args(), |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?);
        }
    }
    Ok(Groups { sessions, models, prior, calls, trend })
}

struct Query {
    params: BTreeMap<String, String>,
    now: i64,
    period: i32,
    zone: TimeZone,
    bounds: Vec<(String, i64)>,
    scope: crate::usage::insight_mail::Scope,
    keys: Vec<String>,
    selected: Vec<String>,
    kept_key: String,
    cache_key: String,
    ready: bool,
    revision: u64,
    fresh: bool,
    sheets: BTreeMap<String, Arc<remote::Sheet>>,
    current: BTreeSet<String>,
}
/// Which computers an answer may lack the latest of, for whoever reads it to say so.
pub(super) fn lists_late(data: &mut Value, updating: Vec<Value>, behind: Vec<Value>) {
    if !updating.is_empty() {
        data["updatingComputers"] = json!(updating);
    }
    if !behind.is_empty() {
        data["behindComputers"] = json!(behind);
    }
}

impl Service {
    fn summary_query(&self, params: BTreeMap<String, String>) -> Result<Query> {
        let now = super::super::limits::now() as i64;
        let period = params
            .get("period")
            .map(|s| s.parse::<i32>())
            .transpose()?
            .unwrap_or(30);
        if !PERIODS.contains(&period) {
            return Err(PERIOD_WORDS.into());
        }
        let zone = params
            .get("zone")
            .and_then(|z| TimeZone::get(z).ok())
            .unwrap_or_else(TimeZone::system);
        let bounds = time_bounds(now, &zone, period * 2)?;
        let scope = self.scope();
        let (keys, selected) = self.keys(&scope, params.get("computer").map(String::as_str));
        // The full admitted scope (including the setup identity) binds a snapshot;
        // a removed computer's former records cannot be returned via this cache.
        let mut narrowed = params.clone();
        let fresh = narrowed.remove("refresh").as_deref() == Some("1");
        let kept_key = hash(&json!([
            narrowed,
            scope.setup,
            keys,
            selected,
            zone.iana_name()
        ]));
        let ready = self.ready();
        let revision = self
            .summary_revision
            .load(std::sync::atomic::Ordering::Acquire);
        let cache_key = hash(&json!([
            kept_key,
            bounds[period as usize].1,
            ready,
            scope.connected
        ]));
        let mut q = Query {
            params,
            now,
            period,
            zone,
            bounds,
            scope,
            keys,
            selected,
            kept_key,
            cache_key,
            ready,
            revision,
            fresh,
            sheets: BTreeMap::new(),
            current: BTreeSet::new(),
        };
        (q.sheets, q.current) = self.sheets(&q);
        Ok(q)
    }

    fn current_summary(&self, query: &Query) -> Option<Value> {
        if query.fresh {
            return None;
        }
        self.summary_cache
            .lock()
            .expect("Insights summary cache")
            .get(&query.cache_key)
            .filter(|kept| kept.revision == query.revision && kept.until >= query.now)
            .map(|kept| kept.value.clone())
    }

    fn kept_summary(&self, query: &Query) -> Option<Value> {
        // (Today's alone isn't kept: tomorrow it would be yesterday's.)
        if query.fresh || query.period == 1 {
            return None;
        }
        let mut slot = self.kept_summary.lock().expect("kept Insights summary");
        slot.get_or_insert_with(|| {
            KeptSummaries::load(&self.home)
        })
        .previous(&query.kept_key)
    }

    /// The answer to a query, with what isn't kept in it: which computers it may lack the latest of.
    pub(super) fn summary_reply(&self, params: BTreeMap<String, String>) -> Result<Value> {
        let computer = params.get("computer").cloned();
        let of_session = params.contains_key("session");
        let zone = params.get("zone").and_then(|zone| TimeZone::get(zone).ok()).unwrap_or_else(TimeZone::system);
        let now = kuvo_store::now_ms();
        let query = self.summary_query(params)?;
        self.looked_at(now, Some(query.want()));
        let current = query.current.clone();
        let times = self.screen_times(&query);
        let mut answer = self.summary_answer(query)?;
        let (mut updating, mut behind) = self.behind_computers(computer.as_deref(), &answer["data"]["pendingComputers"], now);
        let missing = |r: &Value| !r["id"].as_str().is_some_and(|id| current.contains(id));
        updating.retain(missing);
        behind.retain(missing);
        for row in &mut behind {
            if row["standby"] == true && let Some(at) = row["id"].as_str().and_then(|id| times.get(id))
                && row["at"].as_i64().is_none_or(|old| old < *at)
            {
                row["at"] = json!(at);
            }
        }
        let listed = |rows: &[Value], id: &Value| rows.iter().any(|row| row["id"] == *id);
        let mut silent: Vec<Value> = answer["data"]["pendingComputers"].as_array().cloned().unwrap_or_default();
        silent.retain(|row| !listed(&updating, &row["id"]) && !listed(&behind, &row["id"]));
        // (Another computer has none of a session that ran here.)
        let ran: Vec<Value> = answer["data"]["lists"].as_array().into_iter().flatten().filter(|list| list["key"] == "computers")
            .flat_map(|list| list["rows"].as_array().cloned().unwrap_or_default()).collect();
        let about = |rows: &[Value]| -> Vec<Value> { rows.iter().filter(|row| !of_session || ran.is_empty() || listed(&ran, &row["id"])).cloned().collect() };
        let mut notes = super::notes::notes(&about(&behind), &about(&silent), now, &zone);
        if answer["data"]["pendingComputers"].as_array().is_some_and(|p| !p.is_empty()) {
            notes.push("Figures are partial. Some computers haven’t sent all their usage yet.".to_owned());
            if answer["data"]["state"] == "empty" && !updating.is_empty() {
                answer["data"]["state"] = json!("loading");
            }
        }
        if !notes.is_empty() {
            answer["data"]["computerNotes"] = json!(notes);
        }
        lists_late(&mut answer["data"], updating, behind);
        Ok(answer)
    }

    /// The last usable projection immediately; a dirty or expired projection is refreshed
    /// independently, once per query.
    fn summary_answer(&self, query: Query) -> Result<Value> {
        if let Some(answer) = self.current_summary(&query) {
            return Ok(answer);
        }
        if query.sheets.is_empty() && let Some(answer) = self.kept_summary(&query) {
            let key = query.cache_key.clone();
            if self
                .summary_refreshing
                .lock()
                .expect("Insights summary refresh")
                .insert(key.clone())
            {
                let service = self.clone();
                tokio::spawn(async move {
                    let reader = service.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        reader.summarize(query).map_err(|e| e.to_string())
                    })
                    .await;
                    if !matches!(result, Ok(Ok(_))) {
                        eprintln!("Couldn't refresh Insights summary: {result:?}");
                    }
                    service
                        .summary_refreshing
                        .lock()
                        .expect("Insights summary refresh")
                        .remove(&key);
                });
            }
            return Ok(answer);
        }
        self.summarize(query)
    }

    #[cfg(test)]
    pub(super) fn summary(&self, params: BTreeMap<String, String>) -> Result<Value> {
        let query = self.summary_query(params)?;
        self.summarize(query)
    }

    fn summarize(&self, query: Query) -> Result<Value> {
        let Query {
            params,
            now,
            period,
            zone,
            bounds,
            scope,
            keys,
            mut selected,
            sheets,
            current,
            kept_key,
            cache_key,
            ready,
            revision,
            ..
        } = query;
        let params = self.account_slots(params);
        // Never join a writer's catch-up gate, or scan transcripts here. WAL readers
        // see the last committed index, including peer pages already taken, while
        // the writers are still folding new records. One transaction keeps all
        // the groups and the trend on the same SQLite snapshot.
        let path = index_path(&self.home);
        let empty_index = || -> Result<Connection> {
            // First run: the writer creates the durable database independently.
            let db = Connection::open_in_memory()?;
            db.execute_batch(SQL)?;
            Ok(db)
        };
        let mut db = if path.exists() {
            let db = kuvo_store::sqlite::open_saved(&path, std::time::Duration::from_millis(100))?;
            // A first-run writer may have created the file but not published
            // the schema yet. An absent table in a versioned index is an error.
            let has_events: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='event')",
                [],
                |row| row.get(0),
            )?;
            let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
            kuvo_store::format::check_version(
                "Insights database",
                Some(&json!(version)),
                0,
                STEPS.len() as u32,
            )?;
            if !has_events && version == 0 {
                empty_index()?
            } else {
                db
            }
        } else {
            empty_index()?
        };
        let db = db.transaction()?;
        let mut pending =
            self.pending_computers(&db, &scope, params.get("computer").map(String::as_str))?;
        // One source per origin: a screen answer replaces even a half-copied history.
        selected.retain(|id| !sheets.contains_key(id));
        pending.retain(|r| !r["id"].as_str().is_some_and(|id| current.contains(id)));
        for id in sheets.keys().filter(|id| scope.connected.contains(*id) && !current.contains(*id)) {
            if !pending.iter().any(|p| p["id"] == **id) {
                pending.push(json!({"id":id, "name":scope.peers[id]}));
            }
        }
        let named = self.computers(&scope);

        let start = bounds[period as usize].1;
        // (An index no box of #5599 has opened yet has no rollups.)
        let rollups: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='insight_rollup')",
            [],
            |row| row.get(0),
        )?;
        let filter =
            where_summary(&db, &keys, &selected, &params, start, now, bounds[0].1, rollups)?;
        let wh = &filter.clauses;
        // (A record's line is read only where it's asked for: one conversation's.)
        let lined = params.contains_key("session");
        let records = &rollup::records(lined, None, rollups);
        let Groups { sessions, models: mut model_rows, mut prior, mut calls, mut trend } =
            groups(&db, &filter, &bounds, now, lined, rollups)?;
        let mut rows: BTreeMap<_, _> = sessions.into_iter().map(|r| (r.id.clone(), r)).collect();
        let mut peer_totals = BTreeMap::<String, Sums>::new();
        let mut peer_titles = BTreeMap::new();
        for (computer, sheet) in &sheets {
            let other = &sheet.groups;
            for row in &other.sessions {
                rows.entry(row.id.clone()).and_modify(|r| {
                    r.sums.add(&row.sums);
                    r.own |= row.own;
                    r.bot = r.bot.take().max(row.bot.clone());
                    r.root = r.root.take().max(row.root.clone());
                }).or_insert_with(|| row.clone());
            }
            for (_, _, sums) in &other.models {
                peer_totals.entry(computer.clone()).or_default().add(sums);
            }
            model_rows.extend(other.models.iter().cloned());
            peer_titles.extend(sheet.titles.clone());
            prior.add(&other.prior);
            calls += other.calls;
            for ((cost, tokens), (c, t)) in trend.iter_mut().zip(&other.trend) {
                *cost += c;
                *tokens += t;
            }
        }
        let rows: Vec<_> = rows.into_values().collect();
        let mut total = Sums::default();
        let mut tops = BTreeMap::<String, Top>::new();
        for row in &rows {
            total.add(&row.sums);
            let id = row.root.as_ref().unwrap_or(&row.id);
            let top = tops.entry(id.clone()).or_default();
            top.sums.add(&row.sums);
            if id == &row.id {
                top.own |= row.own;
                if row.bot.is_some() {
                    top.bot = row.bot.clone();
                }
            } else {
                top.subagents += 1;
            }
            if top.bot.is_none() {
                top.bot = row.bot.clone();
            }
        }
        let named_here = tops.keys().chain(rows.iter().filter(|_| lined).map(|row| &row.id));
        let mut titles = newest::titles(&db, named_here.map(String::as_str), &keys, rollups)?;
        titles.extend(peer_titles);
        for (id, top) in &mut tops {
            top.title = titles.get(id).cloned();
        }
        let overall = total.rate();
        let mut by_bot = BTreeMap::<String, Vec<(&String, &Top)>>::new();
        let mut loose = vec![];
        for (id, top) in &tops {
            if let Some(bot) = &top.bot {
                by_bot.entry(bot.clone()).or_default().push((id, top));
            } else {
                loose.push(conversation(id, top, true, overall));
            }
        }
        let sessions = if params.contains_key("session") {
            rank_rows(
                rows.iter()
                    .map(|row| {
                        item(
                            "session",
                            &row.id,
                            title(titles.get(&row.id).map(String::as_str)),
                            &row.sums,
                            overall,
                        )
                    })
                    .collect(),
                None,
            )
        } else if params.contains_key("bot") {
            rank_rows(
                by_bot
                    .values()
                    .flatten()
                    .map(|(id, top)| conversation(id, top, false, overall))
                    .collect(),
                None,
            )
        } else {
            let appearances = lineage::Bots::read(&self.home);
            let remote = self
                .peer_bots()
                .into_iter()
                .filter_map(|(_, bot)| Some((bot.id.clone()?, bot)))
                .collect::<BTreeMap<_, _>>();
            for (id, children) in by_bot {
                let mut sums = Sums::default();
                let mut overseen = 0;
                for (_, top) in &children {
                    sums.add(&top.sums);
                    if !top.own {
                        overseen += 1;
                    }
                }
                let appearance = appearances.appearance(&id);
                let peer = remote.get(&id);
                let live = appearance
                    .map(|(name, _)| name)
                    .or_else(|| peer.map(|bot| bot.name.as_str()));
                let kept = match live {
                    Some(_) => None,
                    None => newest::bot_name(&db, &id, rollups)?,
                };
                let name = live.or(kept.as_deref()).unwrap_or("A bot");
                let mut row = item("bot", &id, name, &sums, overall);
                let look = match appearance {
                    Some((_, look)) => look.cloned(),
                    None => peer
                        .and_then(|bot| bot.look.as_ref())
                        .and_then(|look| serde_json::to_value(look).ok()),
                };
                if let Some(look) = look.filter(|look| {
                    ["color", "shape", "face"]
                        .iter()
                        .all(|field| look[*field].is_string())
                }) {
                    row["look"] =
                        json!({"color":look["color"],"shape":look["shape"],"face":look["face"]});
                    for part in ["material", "paint"] {
                        if look[part].is_string() {
                            row["look"][part] = look[part].clone();
                        }
                    }
                }
                if overseen > 0 {
                    row["note"] = json!(format!(
                        "{} session{}",
                        overseen,
                        if overseen == 1 { "" } else { "s" }
                    ));
                }
                row["sessions"] = json!(rank_rows(
                    children
                        .iter()
                        .map(|(id, top)| conversation(id, top, false, overall))
                        .collect(),
                    None
                ));
                loose.push(row);
            }
            rank_rows(loose, None)
        };
        let mut providers = BTreeMap::<String, Sums>::new();
        let mut models = BTreeMap::<String, (String, Sums, BTreeMap<String, Sums>)>::new();
        for (provider, model, s) in model_rows {
            providers.entry(provider.clone()).or_default().add(&s);
            let (key, name) = model_name(model.as_deref());
            let entry = models
                .entry(key)
                .or_insert_with(|| (name, Sums::default(), BTreeMap::new()));
            entry.1.add(&s);
            entry.2.entry(provider).or_default().add(&s);
        }
        let providers = rank_rows(
            providers
                .into_iter()
                .map(|(id, s)| {
                    let mut row = item("provider", &id, &provider_name(&id), &s, overall);
                    row["provider"] = json!(id);
                    row
                })
                .collect(),
            Some(200),
        );
        let models = rank_rows(
            models
                .into_iter()
                .map(|(id, (name, s, providers))| {
                    let provider = providers
                        .into_iter()
                        .max_by(|(_, a), (_, b)| {
                            (a.cost + a.tokens as f64 / 1e9)
                                .total_cmp(&(b.cost + b.tokens as f64 / 1e9))
                        })
                        .map(|(p, _)| p);
                    let mut row = item("model", &id, &name, &s, overall);
                    row["provider"] = json!(provider);
                    row
                })
                .collect(),
            Some(200),
        );
        let computers = {
            let mut query = db.prepare(&format!(
                "SELECT computer,{SUMS} FROM {records} WHERE {wh} AND human=0 GROUP BY computer"
            ))?;
            let rows =
                query.query_map(filter.args(), |r| Ok((r.get::<_, String>(0)?, sums(r, 1)?)))?;
            let mut groups = peer_totals;
            for row in rows {
                let (id, s) = row?;
                groups.entry(id).or_default().add(&s);
            }
            rank_rows(
                groups
                    .into_iter()
                    .map(|(id, s)| {
                        let name = if id == self.alias() {
                            self.name.as_str()
                        } else {
                            named
                                .get(&id)
                                .map(String::as_str)
                                .unwrap_or("Another computer")
                        };
                        item("computer", &id, name, &s, overall)
                    })
                    .collect(),
                Some(200),
            )
        };
        let change=(calls>0).then(||json!({"cost":(prior.cost>0.).then(||(total.cost-prior.cost)/prior.cost),"tokens":(prior.tokens>0).then(||(total.tokens as f64-prior.tokens as f64)/prior.tokens as f64),"cacheRate":overall.zip(prior.rate()).map(|(a,b)|a-b)}));
        let trend: Vec<_> = trend.into_iter().zip(bounds.iter().skip(period as usize))
            .map(|((cost, tokens), (day, _))| json!({"day":day,"cost":cost,"tokens":tokens})).collect();
        let scoped = params.contains_key("session") || params.contains_key("bot");
        let counted = self.counted(&db)?;
        let complete = ready && pending.is_empty();
        let state = if !rows.is_empty() {
            "ready"
        } else if ready || counted.is_some() {
            "empty"
        } else {
            "loading"
        };
        let mut answer = json!({"data":{"state":state,"period":period,"zone":zone.iana_name().unwrap_or("UTC"),"pendingComputers":pending,"totals":measures(&total,overall),"change":change,"trend":trend,"lists":[{"key":if scoped{"sessions"}else{"bots"},"name":if scoped{"Sessions"}else{"Bots"},"rows":sessions},{"key":"providers","name":"Providers","rows":providers},{"key":"models","name":"Models","rows":models},{"key":"computers","name":"Computers","rows":computers}],"standouts":standouts(&tops,overall)}});
        if let Some(counted) = counted {
            answer["data"]["countedAt"] = json!(counted);
        }
        if !complete && state != "loading" {
            answer["data"]["asOf"] = json!(counted.unwrap_or(now));
        }
        // (`asOf` stands for another computer's part too: this is only for what's counted here.)
        if !ready {
            answer["data"]["settling"] = json!(true);
        }
        // Persist a usable answer even if another computer has not sent its part.
        // The current computer's figures must survive the next restart too.
        drop(db);
        if state != "loading" {
            let mut cache = self.summary_cache.lock().expect("Insights summary cache");
            if cache.len() >= 24 {
                cache.clear();
            }
            if !cache
                .get(&cache_key)
                .is_some_and(|kept| kept.revision > revision)
            {
                cache.insert(
                    cache_key,
                    Kept {
                        until: now + 60_000,
                        revision,
                        value: answer.clone(),
                    },
                );
            }
        }
        if state != "loading" && period != 1 {
            // Serialize writes, but the request path never waits for the disk sync
            // while it clones the previous answer from the read cache.
            let _persist = self
                .summary_persist
                .lock()
                .expect("Insights snapshot writer");
            let kept = {
                let mut slot = self.kept_summary.lock().expect("kept Insights summary");
                slot.get_or_insert_with(|| KeptSummaries::load(&self.home)).keep(kept_key, now, &answer)
            };
            if let Some((file, snapshot, old)) = kept {
                let write = || -> Result<()> {
                    kuvo_store::files::create_private_dirs(&self.home.join(KeptSummaries::FOLDER))?;
                    kuvo_store::files::write_atomic(&file, &serde_json::to_vec(&snapshot)?)?;
                    for old in old { kuvo_store::files::remove_file_synced(&old)?; }
                    Ok(())
                };
                if let Err(error) = write() {
                    eprintln!("Couldn't keep Insights summary: {error}");
                }
            }
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod kept_tests {
    use super::*;
    use std::sync::atomic::Ordering::Release;

    #[test]
    fn a_seeded_index_answers_during_a_restart_and_while_other_computers_are_pending() {
        let folder = tempfile::tempdir().unwrap();
        let service = Service::new(
            folder.path().into(),
            "Fixture".into(),
            "first".into(),
            "fixture",
        );
        let at = Timestamp::now().as_millisecond() - 1000;
        let db = service.open().unwrap();
        let mut seq = 0;
        save_event(&db, &mut seq, at,
            json!({"key":"call","session":"ses_fixture","computer":"first","provider":"codex","model":"gpt-6-luna","at":at,"tokens":{"input":100,"output":50,"cacheRead":500,"cacheWrite5m":0,"cacheWrite1h":0}}),
            Some(0.1), Some(150), Some(650), Some(100), Some(500), Some(0), Some(50)).unwrap();
        set(&db, "rust-local-scan", &json!(at)).unwrap();
        drop(db);
        drop(service);

        let reopened = Service::new(
            folder.path().into(),
            "Fixture".into(),
            "first".into(),
            "fixture",
        );
        reopened
            .peer_roster(crate::usage::insight_mail::Scope {
                setup: Some("fixture".into()),
                own: Some("first".into()),
                peers: BTreeMap::from([("second".into(), "Slow computer".into())]),
                connected: BTreeSet::from(["second".into()]),
                ..Default::default()
            })
            .unwrap();
        let gate = reopened.gate.lock().unwrap();
        std::thread::scope(|scope| {
            let (send, receive) = std::sync::mpsc::channel();
            let read = reopened.clone();
            scope.spawn(move || {
                let query =
                    BTreeMap::from([("period".into(), "7".into()), ("zone".into(), "UTC".into())]);
                let _ = send.send(read.summary(query).map_err(|e| e.to_string()));
            });
            // A generous bound only catches waiting on the held gate; it must not
            // fail when concurrent SQLite tests slow this process's disk reads.
            let answer = receive.recv_timeout(std::time::Duration::from_secs(30));
            drop(gate);
            let answer = answer
                .expect("The seeded index must answer without waiting on the catch-up gate")
                .unwrap();
            assert_eq!(answer["data"]["state"], "ready");
            assert_eq!(answer["data"]["totals"]["tokens"], 650);
            assert_eq!(
                answer["data"]["pendingComputers"],
                json!([{"id":"second","name":"Slow computer"}])
            );
            assert!(answer["data"]["asOf"].is_i64());
        });
    }

    #[tokio::test]
    async fn a_completed_summary_survives_restart_and_does_not_wait_for_the_catch_up_gate() {
        let folder = tempfile::tempdir().unwrap();
        let service = Service::new(folder.path().into(), "Fixture".into(), "".into(), "fixture");
        let params = BTreeMap::from([("period".into(), "7".into()), ("zone".into(), "UTC".into())]);
        service.caught_up.store(true, Release);
        service.native_ready.store(true, Release);
        service.engine_ready.store(true, Release);
        let first = service.summary(params.clone()).unwrap();
        assert_eq!(first["data"]["state"], "empty");
        drop(service);

        let reopened = Service::new(folder.path().into(), "Fixture".into(), "".into(), "fixture");
        let gate = reopened.gate.lock().unwrap();
        std::thread::scope(|scope| {
            let (send, receive) = std::sync::mpsc::channel();
            let read = reopened.clone();
            let query = params.clone();
            let runtime = tokio::runtime::Handle::current();
            scope.spawn(move || {
                let _enter = runtime.enter();
                let _ = send.send(read.summary_reply(query).map_err(|e| e.to_string()));
            });
            let answer = receive.recv_timeout(std::time::Duration::from_secs(30));
            drop(gate);
            let answer = answer
                .expect("The previous summary must not wait for the catch-up worker")
                .unwrap();
            assert_eq!(answer["data"]["state"], "empty");
            assert!(answer["data"]["asOf"].is_u64());
            assert_eq!(answer["data"]["totals"], first["data"]["totals"]);
        });
        // A different signed setup never gets the former scope's saved answer.
        let mut new_scope = reopened.scope();
        new_scope.setup = Some("different-setup".into());
        reopened.peer_roster(new_scope).unwrap();
        let loading = reopened.summary_reply(params.clone()).unwrap();
        assert_eq!(loading["data"]["state"], "loading");
        assert!(loading["data"].get("asOf").is_none());
    }
}
