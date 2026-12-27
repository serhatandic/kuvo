//! The overview and pages, read from the index with bounded queries.
use super::*;

// Overview and pages read the SQLite index with bounded SQL results instead of
// expanding every call in memory. Only recognised columns are interpolated.
#[derive(Debug, Clone, Serialize)]
pub(super) struct Metrics {
    pub(super) cost: Option<f64>,
    pub(super) tokens: Option<u64>,
    pub(super) cached: Option<u64>,
    pub(super) input: Option<u64>,
    pub(super) creation: Option<u64>,
    pub(super) output: Option<u64>,
    pub(super) messages: u64,
    pub(super) calls: u64,
    pub(super) processed: Option<u64>,
    pub(super) unpriced: u64,
    pub(super) partial: u64,
}
/// (Over `rollup::records`: a rollup holds `n` records, `unpriced` and `partial` of them so.)
pub(super) const METRICS: &str = "SUM(cost) AS cost,SUM(tokens) AS tokens,SUM(cache_read) AS cached,SUM(input) AS input,SUM(cache_write) AS creation,SUM(output) AS output,COALESCE(SUM(human*n),0) AS messages,COALESCE(SUM(n) FILTER(WHERE human=0),0) AS calls,SUM(processed) AS processed,COALESCE(SUM(unpriced) FILTER(WHERE human=0),0) AS unpriced,COALESCE(SUM(partial) FILTER(WHERE human=0),0) AS partial";
pub(super) fn metrics(row: &rusqlite::Row<'_>, start: usize) -> rusqlite::Result<Metrics> {
    Ok(Metrics {
        cost: row.get(start)?,
        tokens: row.get(start + 1)?,
        cached: row.get(start + 2)?,
        input: row.get(start + 3)?,
        creation: row.get(start + 4)?,
        output: row.get(start + 5)?,
        messages: row.get(start + 6)?,
        calls: row.get(start + 7)?,
        processed: row.get(start + 8)?,
        unpriced: row.get(start + 9)?,
        partial: row.get(start + 10)?,
    })
}
pub(super) fn share(row: &mut Value, totals: &Metrics) {
    row["costShare"] = json!(
        totals
            .cost
            .filter(|v| *v != 0.0)
            .zip(row["cost"].as_f64())
            .map(|(t, n)| n / t)
    );
    row["tokenShare"] = json!(
        totals
            .tokens
            .filter(|v| *v != 0)
            .zip(row["tokens"].as_u64())
            .map(|(t, n)| n as f64 / t as f64)
    );
}
pub(super) struct Filter {
    pub(super) clauses: String,
    pub(super) values: Vec<rusqlite::types::Value>,
}
impl Filter {
    pub(super) fn new(
        keys: &[String],
        selected: &[String],
        given: &BTreeMap<String, String>,
        from: i64,
        to: i64,
    ) -> Self {
        use rusqlite::types::Value as Sql;
        let mut clauses=vec!["event.at>=?1 AND event.at<?2".to_owned(),"event.computer IN (SELECT value FROM json_each(?4))".into(),"NOT EXISTS (SELECT 1 FROM event newer WHERE newer.supersedes=event.key AND newer.computer IN (SELECT value FROM json_each(?3)))".into()];
        let mut values = vec![
            Sql::Integer(from),
            Sql::Integer(to),
            Sql::Text(serde_json::to_string(keys).expect("computer keys")),
            Sql::Text(serde_json::to_string(selected).expect("selected keys")),
        ];
        // (An account is a list of what its usage is counted under: `Service::account_slots`.)
        if let Some(slots) = given.get("account").filter(|v| !v.is_empty()) {
            values.push(Sql::Text(slots.clone()));
            clauses.push(format!("event.account IN (SELECT value FROM json_each(?{}))", values.len()));
        }
        for key in ["bot", "provider", "session"] {
            if let Some(value) = given.get(key).filter(|v| !v.is_empty()) {
                values.push(Sql::Text(value.clone()));
                clauses.push(format!("event.{key}=?{}", values.len()));
            }
        }
        Self {
            clauses: clauses.join(" AND "),
            values,
        }
    }
    pub(super) fn args(&self) -> impl rusqlite::Params + '_ {
        rusqlite::params_from_iter(self.values.iter())
    }
    pub(super) fn range(&self, start: i64, end: i64) -> Self {
        let mut values = self.values.clone();
        values[0] = start.into();
        values[1] = end.into();
        Self {
            clauses: self.clauses.clone(),
            values,
        }
    }
}
pub(super) enum View {
    Overview,
    Sessions,
    Detail,
}
impl Service {
    /// `params` with the account they narrow to as all its usage may be counted under. An account is
    /// asked for by its row in Usage, while a call names the sign-in's place on its computer.
    pub(super) fn account_slots(&self, mut params: BTreeMap<String, String>) -> BTreeMap<String, String> {
        if let Some(account) = params.get("account").filter(|v| !v.is_empty()) {
            let mut slots = match &self.history {
                Some(history) => history.limits.counted_as(account),
                None => BTreeSet::from([account.clone()]),
            };
            // (The local index may predate pairing, as the rail's reader says.)
            let own = format!("{}/", self.own_key());
            let local: Vec<String> = slots.iter().filter_map(|slot| slot.strip_prefix(&own)).map(|provider| format!("{}/{provider}", self.alias())).collect();
            slots.extend(local);
            params.insert("account".into(), json!(slots).to_string());
        }
        params
    }

    /// An answer, with which computers it may lack the latest of.
    pub(super) fn view(&self, params: BTreeMap<String, String>, view: View) -> Result<Value> {
        let now = kuvo_store::now_ms();
        self.looked(now);
        let computer = params.get("computer").cloned();
        let mut answer = self.counted_view(params, view)?;
        let (updating, behind) = self.behind_computers(computer.as_deref(), &answer["data"]["pendingComputers"], now);
        super::summary::lists_late(&mut answer["data"], updating, behind);
        Ok(answer)
    }

    fn counted_view(&self, params: BTreeMap<String, String>, view: View) -> Result<Value> {
        let params = self.account_slots(params);
        let now = super::super::limits::now() as i64;
        let period = params
            .get("period")
            .map(|s| s.parse::<i32>())
            .transpose()?
            .unwrap_or(30);
        let offset = params
            .get("offset")
            .map(|s| s.parse::<u64>())
            .transpose()?
            .unwrap_or(0);
        if ![7, 30, 90, 365].contains(&period)
            || offset > 1_000_000
            || matches!(view, View::Detail) && !params.contains_key("session")
        {
            return Err("Choose a 7, 30, 90 or 365 day period and a valid page.".into());
        }
        let zone = params
            .get("zone")
            .and_then(|z| TimeZone::get(z).ok())
            .unwrap_or_else(TimeZone::system);
        let days = time_bounds(now, &zone, period)?;
        let mut db = {
            let _gate = self.hold();
            let mut db = self.open()?;
            self.ensure(&mut db, now)?;
            db
        };
        // A WAL read transaction keeps the page consistent without blocking indexing.
        let db = db.transaction()?;
        let scope = self.scope();
        let (keys, selected) = self.keys(&scope, params.get("computer").map(String::as_str));
        let filter = Filter::new(&keys, &selected, &params, days[0].1, now + 1);
        let mut local_computers = vec![self.own_key()];
        if self.alias() != self.own_key() {
            local_computers.push(self.alias());
        }
        let pending =
            self.pending_computers(&db, &scope, params.get("computer").map(String::as_str))?;
        let where_sql = &filter.clauses;
        let records = &rollup::records(false, None, true);
        match view {
            View::Detail => {
                let mut query=db.prepare(&format!("SELECT cost,tokens,{} FROM event WHERE {where_sql} AND human=0 ORDER BY at,key LIMIT 101 OFFSET {offset}",body_columns("event")))?;
                let rows = query.query_map(filter.args(), |row| {
                    Ok((
                        body_of(row, 2)?,
                        row.get::<_, Option<f64>>(0)?,
                        row.get::<_, Option<u64>>(1)?,
                    ))
                })?;
                let mut calls = vec![];
                for row in rows {
                    let (body, cost, count) = row?;
                    let mut body: Value = serde_json::from_str(&body)?;
                    body["cost"] = json!(cost);
                    body["tokenCount"] = json!(count);
                    calls.push(body);
                }
                let next = (calls.len() > 100).then_some(offset + 100);
                calls.truncate(100);
                // Calls older than 40 days are kept as totals only (#5599): where any of this
                // conversation's were, the list says so.
                let older = db.query_row(
                    // (A rollup is the record with no key.)
                    &format!("SELECT EXISTS(SELECT 1 FROM {records} WHERE {where_sql} AND human=0 AND key IS NULL)"),
                    filter.args(),
                    |r| r.get::<_, bool>(0),
                )?;
                let destination = self.conversation_destination(
                    params
                        .get("session")
                        .map(String::as_str)
                        .unwrap_or_default(),
                );
                return Ok(
                    json!({"data":{"calls":calls,"next":next,"older":older.then_some(rollup::OLDER_CALLS),"destination":destination,"pendingComputers":pending,"localComputers":local_computers}}),
                );
            }
            View::Sessions => {
                let totals = db.query_row(
                    &format!("SELECT {METRICS} FROM {records} WHERE {where_sql}"),
                    filter.args(),
                    |r| metrics(r, 0),
                )?;
                let mut query=db.prepare(&format!("SELECT session,MAX(last),MAX(latest_computer),{METRICS} FROM (SELECT event.*,FIRST_VALUE(computer) OVER(PARTITION BY session ORDER BY last DESC,key) AS latest_computer FROM {records} WHERE {where_sql}) GROUP BY session ORDER BY MAX(last) DESC,session LIMIT 51 OFFSET {offset}"))?;
                let rows = query.query_map(filter.args(), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        metrics(row, 3)?,
                    ))
                })?;
                let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
                let titles = newest::titles(&db, rows.iter().map(|row| row.0.as_str()), &keys, true)?;
                let mut sessions = vec![];
                let homes = self.bot_homes();
                for row in rows {
                    let (id, at, computer, m) = row;
                    let mut row = json!(m);
                    row["session"] = json!(id);
                    row["title"] = json!(titles.get(&id));
                    row["at"] = json!(at);
                    row["computer"] = json!(computer);
                    row["home"] = json!(homes.get(&id).unwrap_or(&computer));
                    share(&mut row, &totals);
                    sessions.push(row);
                }
                let next = (sessions.len() > 50).then_some(offset + 50);
                sessions.truncate(50);
                return Ok(
                    json!({"data":{"sessions":sessions,"next":next,"pendingComputers":pending,"localComputers":local_computers}}),
                );
            }
            View::Overview => {}
        }
        let (totals, sessions) = db.query_row(
            &format!("SELECT {METRICS},COUNT(DISTINCT session) FROM {records} WHERE {where_sql}"),
            filter.args(),
            |row| Ok((metrics(row, 0)?, row.get::<_, u64>(11)?)),
        )?;
        let mut daily = vec![];
        for (i, (name, start)) in days.iter().enumerate() {
            let range = filter.range(*start, days.get(i + 1).map_or(now + 1, |v| v.1));
            let facts = db.query_row(
                &format!("SELECT {METRICS} FROM {records} WHERE {where_sql}"),
                range.args(),
                |row| metrics(row, 0),
            )?;
            let mut value = json!(facts);
            value["name"] = json!(name);
            daily.push(value);
        }
        let grouped = |name: &str, extra: &str, group: &str| -> Result<Vec<Value>> {
            let mut query=db.prepare(&format!("SELECT {name} AS name,MIN(provider) AS provider,{METRICS} FROM {records} {extra} WHERE {where_sql} AND human=0 GROUP BY {group} ORDER BY COALESCE(SUM(cost),0) DESC,COALESCE(SUM(tokens),0) DESC,name LIMIT 2000"))?;
            let rows = query.query_map(filter.args(), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    metrics(row, 2)?,
                ))
            })?;
            let mut values = vec![];
            for row in rows {
                let (name, provider, m) = row?;
                let mut v = json!(m);
                v["name"] = json!(name);
                v["provider"] = json!(provider);
                share(&mut v, &totals);
                values.push(v);
            }
            Ok(values)
        };
        let providers = grouped("provider", "", "1")?;
        let models = grouped("COALESCE(model,'Unknown model')", "", "1,provider")?;
        let bots = lineage::Bots::read(&self.home);
        let elsewhere = self
            .peer_bots()
            .into_iter()
            .filter_map(|(_, bot)| Some((bot.id?, bot.name)))
            .collect::<BTreeMap<_, _>>();
        // (As it's called now; one that's nowhere, as its newest record has it.)
        let bot_named = |id: &str| -> Result<String> {
            let live = bots.appearance(id).map(|(name, _)| name);
            Ok(match live.or(elsewhere.get(id).map(String::as_str)) {
                Some(name) => name.to_owned(),
                None => newest::bot_name(&db, id, true)?.unwrap_or_else(|| id.to_owned()),
            })
        };
        // (A bot is told from an agent of the same name by the mark before its ID.)
        const BOT: char = '\u{1}';
        let mut agents = grouped(
            "COALESCE(char(1)||bot,agent,provider)",
            "",
            "COALESCE(bot,agent,provider),CASE WHEN bot IS NULL THEN provider END",
        )?;
        for row in &mut agents {
            if let Some(id) = row["name"].as_str().and_then(|name| name.strip_prefix(BOT)) {
                row["name"] = json!(bot_named(id)?);
            }
        }
        let skills = grouped("skill.value", ",json_each(event.skills) AS skill", "1")?;
        let days_shared = daily
            .iter()
            .cloned()
            .map(|mut row| {
                share(&mut row, &totals);
                row
            })
            .collect::<Vec<_>>();
        let mut total = json!(totals);
        total["sessions"] = json!(sessions);
        let issues = self.issues.lock().expect("usage issues").clone();
        let counted = self.counted(&db)?;
        let mut current = vec![(self.own_key().to_owned(), self.name.clone())];
        if let Some(directory) = &self.directory {
            for member in &directory.view().roster.members {
                let key = kuvo_wire::keys::encode(&member.key);
                if let Some(name) = scope.peers.get(&key) {
                    current.push((key, name.clone()));
                }
            }
        } else {
            current.extend(
                scope
                    .peers
                    .iter()
                    .map(|(id, name)| (id.clone(), name.clone())),
            );
        }
        let chosen = params.get("computer").map(String::as_str);
        let requested_provider = params.get("provider").map(String::as_str);
        let mut coverage = vec![];
        for (id, name) in &current {
            if chosen.is_some_and(|key| key != id) {
                continue;
            }
            let (scanned, issues, stale) = if id == self.own_key() {
                (counted, issues.iter().cloned().collect::<Vec<_>>(), false)
            } else {
                let kept = self.peer_scan(&db, id)?.unwrap_or_default();
                let scanned = kept["scanned"].as_i64();
                let issues = kept["issues"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                // A change-driven index remains current while its peer is connected,
                // even with no new log lines to advance its counted timestamp.
                let away = self
                    .directory
                    .as_ref()
                    .and_then(|d| kuvo_wire::keys::decode_exact(id).map(|key| d.view().away(&key)))
                    .unwrap_or(true);
                (
                    scanned,
                    issues,
                    away && scanned.is_some_and(|at| now - at > 10 * 60_000),
                )
            };
            let issues = issues
                .into_iter()
                .filter(|issue| requested_provider.is_none_or(|provider| provider == issue))
                .collect::<Vec<_>>();
            let mut row = json!({"key":id,"name":name,"stale":stale,"issues":issues});
            if let Some(scanned) = scanned {
                row["scanned"] = json!(scanned);
            }
            coverage.push(row);
        }
        let computers = current
            .into_iter()
            .chain(
                scope
                    .historical
                    .iter()
                    .map(|(id, name)| (id.clone(), name.clone())),
            )
            .map(|(key, name)| json!({"key":key,"name":name}))
            .collect::<Vec<_>>();
        let bot_choices = {
            let mut query=db.prepare(&format!("SELECT DISTINCT bot FROM {records} WHERE bot IS NOT NULL AND computer IN (SELECT value FROM json_each(?))"))?;
            let rows = query.query_map([serde_json::to_string(&keys)?], |r| {
                r.get::<_, String>(0)
            })?;
            let mut named = vec![];
            for bot in rows {
                let bot = bot?;
                named.push((bot_named(&bot)?, bot));
            }
            named.sort_by_cached_key(|(name, bot)| (name.to_ascii_lowercase(), bot.clone()));
            named
                .into_iter()
                .map(|(name, key)| json!({"key":key,"name":name}))
                .collect::<Vec<_>>()
        };
        let state = if !self.ready() || !pending.is_empty() {
            "loading"
        } else if coverage.iter().any(|r| r["stale"] == true) {
            "stale"
        } else if totals.partial > 0
            || coverage.iter().any(|r| {
                !r["scanned"].is_number() || r["issues"].as_array().is_some_and(|a| !a.is_empty())
            })
        {
            "partial"
        } else if sessions == 0 {
            "empty"
        } else {
            "ready"
        };
        let unavailable = if providers
            .iter()
            .any(|r| r["name"] == "cursor" && r["partial"].as_u64().unwrap_or(0) > 0)
        {
            vec!["Grok Build API call counts where the run only reports context size"]
        } else {
            vec![]
        };
        let updated_day = counted
            .and_then(|at| Timestamp::from_millisecond(at).ok())
            .map(|at| at.to_zoned(zone.clone()).date().to_string());
        Ok(
            json!({"data":{"totals":total,"daily":daily,"providers":providers,"breakdowns":{"model":models,"agent":agents,"skill":skills,"day":days_shared},"computers":computers,"bots":bot_choices,"coverage":coverage,"state":state,"zone":zone.iana_name().unwrap_or("UTC"),"period":period,"pendingComputers":pending,"updatedDay":updated_day,"scanning":!self.ready(),"localComputers":local_computers,"unavailable":unavailable}}),
        )
    }
}

macro_rules! route {
    ($name:ident,$path:literal) => {
        struct $name;
        impl RouteSpec for $name {
            type Body = ();
            const ROUTE: &'static Route = &Route {
                relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
                paths: &[],
                method: "GET",
                path: $path,
                feature: "",
                answers: &[(200, &Shape::Primitive(Primitive::Any))],
                body: None,
            };
        }
        impl JsonStatus<200> for $name {
            type Body = Value;
        }
    };
}
route!(Overview, "kuvo/agents/api/kuvo/insights");
route!(Sessions, "kuvo/agents/api/kuvo/insights/sessions");
route!(Detail, "kuvo/agents/api/kuvo/insights/sessions/:id");
pub(crate) fn register_views(routes: &mut Registry, service: Service) {
    let overview = service.clone();
    routes.register::<Overview, _, _>(Access::Any, move |call| {
        let service = overview.clone();
        let params = crate::artifacts::routes::parse_query(&call.request.path);
        async move {
            read_view(
                service,
                if params.contains_key("session") {
                    View::Detail
                } else {
                    View::Overview
                },
                params,
            )
            .await
            .map(RouteReply::json::<200>)
        }
    });
    let sessions = service.clone();
    routes.register::<Sessions, _, _>(Access::Any, move |call| {
        let service = sessions.clone();
        let params = crate::artifacts::routes::parse_query(&call.request.path);
        async move {
            read_view(service, View::Sessions, params)
                .await
                .map(RouteReply::json::<200>)
        }
    });
    routes.register::<Detail, _, _>(Access::Any, move |call| {
        let service = service.clone();
        let mut params = crate::artifacts::routes::parse_query(&call.request.path);
        if let Some(id) = call.param("id") {
            params.insert("session".into(), crate::artifacts::routes::decode_param(id));
        }
        async move {
            read_view(service, View::Detail, params)
                .await
                .map(RouteReply::json::<200>)
        }
    });
}
pub(super) fn validate_period(
    params: &mut BTreeMap<String, String>,
    allowed: &[i32],
    message: &str,
) -> std::result::Result<(), Refusal> {
    let given = params.get("period").map(String::as_str).unwrap_or("30");
    let period = given
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| allowed.iter().any(|p| f64::from(*p) == *n))
        .map(|n| n as i32)
        .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, message))?;
    if params.contains_key("period") {
        params.insert("period".into(), period.to_string());
    }
    Ok(())
}
/// Insights couldn't be read here (its index can't be opened, say): said in plain words, with
/// what went wrong kept in the log.
pub(super) fn unavailable(error: impl std::fmt::Display) -> Refusal {
    eprintln!("Insights couldn't be read: {error}");
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "Insights is unavailable on this computer.",
    )
}
pub(super) async fn read_view(
    service: Service,
    view: View,
    mut params: BTreeMap<String, String>,
) -> std::result::Result<Value, Refusal> {
    let message = "Choose a 7, 30, 90 or 365 day period and a valid page.";
    validate_period(&mut params, &[7, 30, 90, 365], message)?;
    if let Some(given) = params.get("offset") {
        let offset = if given.trim().is_empty() {
            Some(0.)
        } else {
            given.trim().parse::<f64>().ok()
        };
        let offset = offset
            .filter(|n| n.is_finite() && *n >= 0. && *n <= 1_000_000. && n.fract() == 0.)
            .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, message))?
            as u64;
        params.insert("offset".into(), offset.to_string());
    }
    if matches!(view, View::Detail) && params.get("session").is_none_or(String::is_empty) {
        return Err(Refusal::new(StatusCode::BAD_REQUEST, message));
    }
    tokio::task::spawn_blocking(move || service.view(params, view).map_err(unavailable))
        .await
        .map_err(|e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}
