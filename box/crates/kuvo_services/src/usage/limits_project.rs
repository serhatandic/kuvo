//! The accepted limits projected for clients: rows, rings and their levels.
use super::{counts::{Count, Signs, counts_resets}, *};

/// A computer whose sign-in can read an account's resets, and what it last read.
struct ResetHolder {
    place: Value,
    count: Count,
    agents: bool,
}

/// The account's resets as the newest count of any computer has them, never as the computer that
/// read its limits does: that one may not be able to read them. A count from before a reset was
/// used, or too old, is `old` and can't be used.
fn put_resets(row: &mut Value, holders: &[ResetHolder], signs: Option<&Signs>, allowed: bool, now: u64) {
    let newest = holders.iter().max_by_key(|h| (h.count.holds(signs, now), h.count.read));
    let Some(ResetHolder { count: newest, .. }) = newest else {
        return;
    };
    let mut extra = serde_json::to_value(&newest.extra).unwrap_or_default();
    if let Some(extra) = extra.as_object_mut() {
        extra.shift_remove("knew");
    }
    let holds = newest.holds(signs, now);
    if !holds {
        extra["old"] = json!(true);
    }
    let holder = holders.iter().filter(|holder| holder.count.usable()).max_by_key(|holder| {
        (holder.place["away"] != true, holder.place["here"] == true, holder.count.read)
    });
    extra["usable"] = json!(holds && newest.left > 0 && holder.is_some());
    if let Some(holder) = holder {
        let mut on = json!({"key":holder.place["key"],"name":holder.place["name"]});
        if holder.place["here"] == true {
            on["here"] = json!(true);
        }
        extra["on"] = on;
        if holder.agents && allowed {
            extra["agents"] = json!(true);
        }
    }
    if !row["extras"].is_array() {
        row["extras"] = json!([]);
    }
    let Some(extras) = row["extras"].as_array_mut() else {
        return;
    };
    let given = |e: &Value| e["kind"] == "resets" || e["kind"] == "unreadable" && e["id"] == "resets";
    match extras.iter().position(given) {
        Some(at) => extras[at] = extra,
        None => extras.push(extra),
    }
}

impl Service {
    pub(super) fn publish(&self, state: &Saved, now: u64) -> (Value, Vec<Fact>) {
        let mut accounts = vec![];
        let mut rows: Vec<Value> = vec![];
        let mut notices: Vec<Fact> = vec![];
        // The contract names the supported service families even when no account is
        // signed into one. Keep the TypeScript order; active rows remain independent.
        let services = [
            Provider::Claude,
            Provider::Codex,
            Provider::Cursor,
            Provider::Grok,
            Provider::Antigravity,
            Provider::Copilot,
            Provider::Openrouter,
            Provider::Zai,
            Provider::Opencode,
        ]
        .into_iter()
        .filter(|service| self.reads(service))
        .collect::<Vec<_>>();
        let mut updated = 0;
        struct Group {
            entry: Entry,
            boxes: Vec<Value>,
            candidates: BTreeMap<String, Vec<Trail>>,
            order: Vec<String>,
            resets: Vec<ResetHolder>,
            signs: Option<Signs>,
            members: Vec<view::Member>,
            no_allowance: bool,
        }
        let mut groups = Vec::<Group>::new();
        let mut group_ids = BTreeMap::<String, usize>::new();
        let mut book = self.peer_book.lock().expect("peer limits");
        let borrowed = state
            .ordered()
            .into_iter()
            .filter_map(|entry| {
                entry.borrowed_until?;
                let peer = book.freshest(&entry.account, now)?;
                (peer.facts.checked > entry.facts.checked)
                    .then(|| (entry.account.provider.clone(), peer.clone()))
            })
            .collect::<BTreeMap<_, _>>();
        let mut add = |entry: &Entry,
                       key: &str,
                       name: &str,
                       here: bool,
                       away: bool,
                       away_at: Option<u64>,
                       agents_reset: bool| {
            // Every view, card, notice and the plan tool are drawn from here: a service whose
            // limits aren't read shows nothing, whichever computer kept it.
            if !self.reads(&entry.account.service) {
                return;
            }
            // Older peers may have kept a Codex CLI snapshot before native
            // maker-account proof was mandatory. It can describe no admitted
            // account, and must not contribute a second or unnamed circle.
            let account = &entry.account;
            if account.service == Provider::Codex
                && (account.account.is_some()
                    || account.provider == "codex-cli"
                    || account.provider.starts_with("codex-cli@"))
                && !account.identity.as_ref().is_some_and(|identity| {
                    identity.len() == 16
                        && identity
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
            {
                return;
            }
            if entry
                .facts
                .problem
                .as_ref()
                .is_some_and(|p| p.kind == super::super::plan_facts::ProblemKind::None)
            {
                return;
            }
            let (mut local, row) = project(entry, key, name, now);
            if here {
                if let Some(peer) = borrowed.get(&entry.account.provider) {
                    let fields = local.as_object_mut().expect("account");
                    fields.insert(
                        "windows".into(),
                        json!(
                            peer.windows
                                .iter()
                                .filter(
                                    |w| !w.aged_out(now) && peer.facts.no_allowance != Some(true)
                                )
                                .map(|w| shown(w, now))
                                .collect::<Vec<_>>()
                        ),
                    );
                    if let Some(plan) = &peer.facts.plan {
                        fields.insert("plan".into(), json!(plan));
                    } else if peer.facts.no_allowance == Some(true) {
                        fields.shift_remove("plan");
                    }
                    if let Some(balance) = &peer.facts.balance {
                        fields.insert("balance".into(), json!(balance));
                    }
                    if peer.facts.extras.is_empty() {
                        fields.shift_remove("extras");
                    } else {
                        fields.insert("extras".into(), json!(peer.facts.extras));
                    }
                    fields.shift_remove("problem");
                    fields.insert("next".into(), json!(entry.borrowed_until));
                }
                accounts.push(local);
            }
            let id = entry.account.row(key);
            let mut box_record = row["boxes"][0].clone();
            if !here {
                box_record
                    .as_object_mut()
                    .expect("box")
                    .shift_remove("here");
            }
            if away {
                box_record["away"] = json!(true);
            }
            if let Some(checked) = entry.facts.checked {
                box_record["checked"] = json!(checked);
            }
            let group = if let Some(index) = group_ids.get(&id) {
                &mut groups[*index]
            } else {
                group_ids.insert(id.clone(), groups.len());
                groups.push(Group {
                    entry: entry.clone(),
                    boxes: vec![],
                    candidates: BTreeMap::new(),
                    order: vec![],
                    resets: vec![],
                    signs: None,
                    members: vec![],
                    no_allowance: false,
                });
                groups.last_mut().expect("group")
            };
            if let Some(count) = Count::of(&account.service, &entry.facts) {
                group.resets.push(ResetHolder { place: box_record.clone(), count, agents: agents_reset });
            }
            group.boxes.push(box_record);
            group.members.push(view::Member {
                entry: entry.clone(),
                computer: key.to_owned(),
                name: name.to_owned(),
                here,
                away,
                away_at,
            });
            // The account is named as this computer names its own sign-in, even with no name: another
            // computer's name for its own sign-in to it (an "Earlier sign-in" kept there) never
            // renames this one. Held only elsewhere, the first name given is kept.
            let named = |account: &Account| account.label.clone().filter(|s| !s.trim().is_empty());
            let held_here = group.members.iter().any(|m| m.here);
            let label = if held_here {
                group
                    .members
                    .iter()
                    .find(|m| m.here)
                    .and_then(|m| named(&m.entry.account))
            } else {
                named(&group.entry.account).or_else(|| named(&entry.account))
            };
            if group.entry.account.account.is_none() && entry.account.account.is_some() {
                group.entry.account = entry.account.clone();
            }
            group.entry.account.label = label;
            group.entry.account.login = group
                .members
                .iter()
                .filter(|m| m.here)
                .find_map(|m| m.entry.account.login.clone());
            for trail in ordered_trails(entry)
                .into_iter()
                .filter(|_| !entry.no_allowance())
            {
                let key = trail.current.limit_key();
                if !group.order.contains(&key) {
                    group.order.push(key.clone());
                }
                updated = updated.max(trail.current.read);
                group.candidates.entry(key).or_default().push(trail.clone());
            }
            for fact in entry
                .notices
                .iter()
                .filter(|n| !entry.no_allowance() && n.current(now))
            {
                if !notices.iter().any(|n| n.id == fact.id) {
                    // The computer forwarding the warning may not hold this sign-in.
                    let mut fact = fact.clone();
                    let side = if account.account.is_some() { "agents" } else { "engine" };
                    fact.open = format!("usage:{}|{key}|account-{side}-{}", fact.row, account.provider);
                    notices.push(fact);
                }
            }
        };
        let allowed = self
            .reset_permission
            .lock()
            .expect("reset permissions")
            .clone();
        for entry in state.ordered() {
            add(
                entry,
                &self.key,
                &self.name,
                true,
                false,
                None,
                allowed.get(&entry.account.row(&self.key)) == Some(&true),
            );
        }
        let mut peers = book
            .peers
            .iter()
            .filter(|(key, _)| book.roster.contains_key(*key))
            .collect::<Vec<_>>();
        peers.sort_by(|(a, x), (b, y)| x.name.cmp(&y.name).then(a.cmp(b)));
        for (key, peer) in peers {
            for account in &peer.accounts {
                let trails = peer.trails_for(key, account).cloned().unwrap_or_else(|| {
                    account
                        .windows
                        .iter()
                        .filter_map(|w| Trail::new(w.clone()).map(|t| (w.id.clone(), t)))
                        .collect()
                });
                let entry = Entry {
                    account: account.account(),
                    facts: account.facts.clone(),
                    trails,
                    partial_missing: BTreeSet::new(),
                    window_order: account.windows.iter().map(|w| w.id.clone()).collect(),
                    notices: account.notices.clone(),
                    refusals: account.facts.consecutive_failures.unwrap_or(0),
                    borrowed_until: None,
                };
                add(
                    &entry,
                    key,
                    &peer.name,
                    false,
                    now.saturating_sub(peer.heard) > AWAY,
                    Some(peer.heard.saturating_add(AWAY)),
                    account.agents_reset,
                );
            }
        }
        // Reconcile in observation order against the already accepted account window,
        // not by whichever computer's checked timestamp happened to be newest.
        let mut reset_noticed = false;
        let before = serde_json::to_vec(&book.groups).ok();
        let paired = !book.roster.is_empty();
        book.groups.retain(|id, _| group_ids.contains_key(id));
        for (id, index) in group_ids {
            let group = &mut groups[index];
            // An explicit Go entitlement refusal is not a transient read failure.
            // A stale reading from another holder cannot keep its circle alive.
            if group.entry.account.service == Provider::Opencode
                && let Some(entitlement) = super::super::plan_facts::latest_go_entitlement(
                    group.members.iter().map(|m| &m.entry.facts),
                )
                && entitlement.ended
            {
                book.groups.remove(&id);
                group.entry.trails.clear();
                group.entry.window_order.clear();
                continue;
            }
            group.no_allowance = group
                .members
                .iter()
                .filter(|m| {
                    m.entry.no_allowance()
                        || !m.entry.trails.is_empty()
                        || m.entry.facts.balance.is_some()
                        || !m.entry.facts.extras.is_empty()
                })
                .max_by_key(|m| {
                    let facts = &m.entry.facts;
                    let no_allowance = m.entry.no_allowance();
                    let actual = m.entry.trails.values().map(|t| t.current.read).max();
                    let observed =
                        if no_allowance {
                            if facts.problem.as_ref().is_none_or(|p| {
                                p.kind == super::super::plan_facts::ProblemKind::Ended
                            }) {
                                facts.meter_read().or(actual)
                            } else {
                                facts.values_read.or(actual)
                            }
                        } else {
                            actual.or_else(|| facts.meter_read())
                        };
                    (observed, no_allowance)
                })
                .is_some_and(|m| m.entry.no_allowance());
            if group.no_allowance {
                book.groups.remove(&id);
                continue;
            }
            {
                use super::super::readings::Source;
                // A complete maker inventory establishes which scoped
                // meters exist, even after its next attempt fails. Older
                // peer-only meters cannot reappear as it gets stale.
                let authoritative = matches!(group.entry.account.service, Provider::Claude | Provider::Codex);
                let members = &group.members;
                let inventory = |member: &view::Member| {
                    let entry = &member.entry;
                    entry.facts.window_set_read.or_else(|| {
                        // Older computers do not mail the explicit marker.
                        let read = entry.facts.meter_read()?;
                        (!entry.facts.partial && !entry.trails.is_empty()
                            && entry.trails.values().all(|trail| {
                                trail.current.source == Source::Usage && trail.current.read == read
                            })).then_some(read)
                    })
                };
                if let Some((checked, full)) = members.iter()
                    .filter_map(|member| Some((inventory(member)?, member)))
                    .max_by_key(|(checked, _)| *checked)
                {
                    let keys = full.entry.trails.values()
                        .map(|trail| trail.current.limit_key()).collect::<BTreeSet<_>>();
                    // For other makers it only ends the wait for a limit that has
                    // reset and that nothing but partial readings still remembers.
                    let only_remembered = |id: &String, trails: &[Trail]| {
                        trails.iter().all(|t| t.current.expired(now) && t.current.read <= checked)
                            && members.iter().all(|member| {
                                member.entry.facts.partial
                                    || member.entry.trails.values()
                                        .all(|t| t.current.limit_key() != *id)
                            })
                    };
                    group.candidates.retain(|id, trails| {
                        if keys.contains(id) {
                            return true;
                        }
                        if !authoritative {
                            return !only_remembered(id, trails);
                        }
                        trails.iter().any(|trail| {
                            trail.current.read > checked
                                && (trail.current.source == Source::Usage
                                    || now.saturating_sub(checked) >= super::super::readings::FRESH_WINDOW_MS)
                        })
                    });
                }
            }
            let had = book.groups.contains_key(&id);
            if paired
                || group.boxes.len() > 1
                || had
                || group.candidates.values().any(|c| c.len() > 1)
            {
                let explained = book.reset_known(&id, now, false);
                let used = book.reset_known(&id, now, true);
                let agreed = book.groups.entry(id.clone()).or_default();
                let refilled = reconcile_after_reset(
                    &group.entry.account.service, agreed, &mut group.candidates, now, explained, used,
                );
                if group.entry.account.service == Provider::Codex {
                    recover_empty_codex_week(agreed, &group.members, now);
                }
                take_trails(&mut group.entry, &group.order, agreed);
                if refilled && counts_resets(&group.entry.account) {
                    book.notice_reset(&self.key, &id, false, now);
                    reset_noticed = true;
                }
            }
            group.signs = book.resets_used.get(&id).cloned();
        }
        if reset_noticed || before != serde_json::to_vec(&book.groups).ok() {
            self.save_peers(&book);
        }
        let pending = book
            .pending()
            .map(|(id, name)| json!({"id":id,"name":name}))
            .collect::<Vec<_>>();
        drop(book);
        // One OpenCode Go subscription can be signed in to with several keys and through its
        // website. Join only the displayed accounts, after reconciling each one's readings and
        // entitlement independently: everything drawn from the rows, the cards, the rail, the menu
        // bar and the Windows tray, then has it once.
        let ring_pins = self.settings.ring_pins().ok();
        let pinned_go = ring_pins.as_ref().and_then(|(pins, _)| pins.get("opencode")).and_then(Value::as_str);
        let months = groups.iter().enumerate().filter(|(_, group)| !group.no_allowance)
            .filter_map(|(at, group)| Some(GoMonth { at, resets: go_month(&group.entry)?, key: group.entry.facts.go_api_key }))
            .collect::<Vec<_>>();
        let mut groups = groups.into_iter().map(Some).collect::<Vec<_>>();
        let mut joined = BTreeMap::<String, Vec<String>>::new();
        for mut plan in one_go_plan(&months, now) {
            // Prefer a previously pinned sign-in, otherwise the same one on every computer.
            plan.sort_by_key(|at| {
                let id = groups[*at].as_ref().map(|group| group.entry.account.row("")).unwrap_or_default();
                (Some(id.as_str()) != pinned_go, id)
            });
            let first = plan.iter().min().copied().unwrap_or_default();
            let mut members = plan.iter().filter_map(|at| groups[*at].take()).collect::<Vec<_>>();
            let ids = members.iter().map(|group| group.entry.account.row(&self.key)).collect::<Vec<_>>();
            joined.extend(ids.iter().map(|id| (id.clone(), ids.clone())));
            let trails = joined_trails(&Provider::Opencode, members.iter().map(|group| &group.entry.trails), now);
            let rest = members.split_off(1);
            let Some(mut lead) = members.pop() else { continue };
            for other in rest {
                let (account, named) = (other.entry.account, &mut lead.entry.account);
                named.label = named.label.take().or(account.label);
                named.login = named.login.take().or(account.login);
                lead.order.extend(other.order.into_iter().filter(|key| !lead.order.contains(key)).collect::<Vec<_>>());
                lead.boxes.extend(other.boxes);
                lead.members.extend(other.members);
                lead.resets.extend(other.resets);
            }
            take_trails(&mut lead.entry, &lead.order, &trails);
            groups[first] = Some(lead);
        }
        let mut row_entries = vec![];
        for mut group in groups.into_iter().flatten() {
            // A newer confirmed absence beats old windows another computer retained.
            if group.no_allowance {
                continue;
            }
            group.members.retain(|m| !m.entry.no_allowance());
            group.entry.facts = view::merged_facts(&group.members);
            let first = &group.boxes[0];
            let key = first["key"].as_str().unwrap_or_default();
            let name = first["name"].as_str().unwrap_or_default();
            let (_, mut row) = project(&group.entry, key, name, now);
            // A peer's failed or incomplete check doesn't make its old
            // plan fresh, nor invalidate a different holder's current answer.
            let current_plan = group.members.iter()
                .filter(|m| m.entry.plan_at() == group.entry.plan_at())
                .find_map(|m| m.entry.current_plan(now));
            if let Some(plan) = current_plan {
                row["currentPlan"] = json!(plan);
                row["plan"] = json!(plan);
            } else {
                let row = row.as_object_mut().expect("row");
                row.shift_remove("currentPlan");
                if group.entry.account.account.is_some() { row.shift_remove("plan"); }
            }
            row["title"] = json!(group.entry.display_name_with_plan(current_plan));
            row["boxes"] = json!(group.boxes);
            if group.boxes.iter().all(|b| b["away"] == true) {
                row["away"] = json!(true);
            }
            let usage = view::display(&group.entry, &group.members, now);
            for ring in row["rings"]
                .as_object_mut()
                .into_iter()
                .flat_map(|rings| rings.values_mut())
            {
                if let Some(meter) = usage["meters"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|meter| meter["window"] == ring["window"])
                {
                    ring["state"] = meter["state"].clone();
                    ring["readAt"] = meter["readAt"].clone();
                    if let Some(until) = meter.get("freshUntil") {
                        ring["freshUntil"] = until.clone();
                    }
                }
            }
            row["usage"] = usage;
            for fact in notices
                .iter_mut()
                .filter(|n| row["id"].as_str() == Some(&n.row))
            {
                if let Some(source) = group
                    .members
                    .iter()
                    .find_map(|m| m.entry.trails.get(&fact.window))
                {
                    let key = source.current.limit_key();
                    if let Some(chosen) = group.entry.trails.values().find(|t| {
                        t.current.limit_key() == key && t.current.resets_at == fact.resets_at
                    }) {
                        fact.window = chosen.current.id.clone();
                    }
                }
            }
            let row_allowed = allowed.get(row["id"].as_str().unwrap_or_default()) != Some(&false);
            if row["ended"] != true {
                put_resets(&mut row, &group.resets, group.signs.as_ref(), row_allowed, now);
            }
            rows.push(row);
            let signed_out = group.members.iter()
                .filter(|m| m.entry.facts.problem.as_ref().is_some_and(super::super::plan_facts::Problem::signed_out))
                .map(|m| m.name.clone()).collect::<BTreeSet<_>>();
            row_entries.push((group.entry, signed_out));
        }
        view::named(&mut rows);
        // Local account metadata uses the same merged plan as its setup-wide row.
        for local in &mut accounts {
            if let Some(row) = rows.iter().find(|row| row["boxes"].as_array().is_some_and(|boxes|
                boxes.iter().any(|b| b["here"] == true && b["provider"] == local["provider"]))) {
                local["title"] = row["title"].clone();
                if let Some(short) = row.get("shortName") {
                    local["shortName"] = short.clone();
                }
                if let Some(plan) = row.get("currentPlan") {
                    local["currentPlan"] = plan.clone();
                    local["plan"] = plan.clone();
                } else {
                    let native = local["agent"].is_string();
                    let local = local.as_object_mut().expect("account");
                    local.shift_remove("currentPlan");
                    if native { local.shift_remove("plan"); }
                }
            }
        }
        let mut siblings = BTreeMap::<String, usize>::new();
        for (row, (entry, _)) in rows.iter().zip(&row_entries) {
            // A second signed-in Codex account still makes the first one's
            // name relevant even if it has not reported a usable limit yet.
            let started_over = row["ended"] != true && !entry.no_allowance() && !entry.trails.is_empty();
            if view::has_place(row) || started_over || row["agent"] == "codex" {
                *siblings.entry(view::rail_key(row).to_owned()).or_default() += 1;
            }
        }
        // Number unnamed accounts by stable row identity, not which computer lists them first.
        let mut numbered = (0..rows.len()).collect::<Vec<_>>();
        numbered.sort_by_key(|&i| (view::rail_key(&rows[i]), rows[i]["id"].as_str()));
        let mut next = BTreeMap::<String, usize>::new();
        let mut numbers = vec![0; rows.len()];
        for i in numbered {
            let n = next.entry(view::rail_key(&rows[i]).to_owned()).or_default();
            *n += 1;
            numbers[i] = *n;
        }
        // The limits an agent's accounts have, for one of them that hasn't been read yet.
        let mut known = BTreeMap::<String, Vec<Window>>::new();
        for (row, (entry, _)) in rows.iter().zip(&row_entries) {
            let windows = known.entry(view::rail_key(row).to_owned()).or_default();
            for window in ordered_trails(entry).into_iter().map(|trail| &trail.current).filter(|window| view::own_limit(window)) {
                if !windows.iter().any(|other| other.minutes == window.minutes) {
                    windows.push(window.clone());
                }
            }
        }
        let caps = self.settings.pause_caps().unwrap_or_default();
        for ((row, (entry, signed_out)), number) in rows.iter_mut().zip(&row_entries).zip(numbers) {
            let count = siblings.get(view::rail_key(row)).copied().unwrap_or(1);
            let id = row["id"].as_str().unwrap_or_default().to_owned();
            let mut caps = caps.clone();
            caps.join(&id, joined.get(&id).map(Vec::as_slice).unwrap_or_default());
            let beside = view::Beside {
                pauses: [300, 10080].map(|minutes| (minutes, caps.percent(&id, &[], minutes).unwrap_or(0))),
                known: known.get(view::rail_key(row)).map(Vec::as_slice).unwrap_or_default(),
                signed_out: signed_out.iter().map(String::as_str).collect(),
            };
            row["card"] = view::card(entry, row, now, count, number, &beside);
            row["usage"]["title"] = row["title"].clone();
            for notice in notices.iter_mut().filter(|n| row["id"].as_str() == Some(&n.row)) {
                notice.account_name = row["title"].as_str().unwrap_or_default().to_owned();
            }
        }
        view::tell_apart(&mut rows);
        notices.retain(|notice| {
            rows.iter()
                .find(|row| row["id"] == notice.row)
                .and_then(|row| row["windows"].as_array())
                .is_some_and(|windows| {
                    windows.iter().any(|w| {
                        w["id"] == notice.window && w["resetsAt"].as_u64() == notice.resets_at
                    })
                })
        });
        let own_notices = notices
            .iter()
            .filter(|n| n.forwarder.as_deref() == Some(self.key.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        let empty_pins = serde_json::Map::new();
        let pins = ring_pins.as_ref().map(|(pins, _)| pins);
        for row in &mut rows {
            row["card"]["ringPin"] = view::pin_control(row, pins);
        }
        let mut rail = view::rail(&rows, pins.unwrap_or(&empty_pins));
        // One circle per agent. Combine its accounts without changing pins or plan selection.
        let usage = &state.rail_use;
        let mut totals = BTreeMap::<&str, TurnUse>::new();
        for row in &rows {
            let ids = counted_as(row, &joined);
            let total = totals.entry(view::rail_key(row)).or_default();
            for account in ids.iter().filter_map(|id| usage.get(id)) {
                total.turns += account.turns;
                total.last = total.last.max(account.last);
            }
        }
        rail.sort_by_key(|item| std::cmp::Reverse(totals.get(item["key"].as_str().unwrap_or_default()).copied()));
        self.menu.publish(&rows, now);
        *self.joined.lock().expect("joined sign-ins") = Some(joined);
        let mut data = json!({"accounts":accounts,"rows":rows,"rail":rail,"services":services,"pendingComputers":pending,"refreshPending":self.refreshing.try_lock().is_err(),"refreshFailed":self.cache_error.is_some()||self.refresh_failed.load(std::sync::atomic::Ordering::Relaxed),"notificationAvailability":settings::notification_availability(),"notices":notices,"ownNotices":own_notices});
        let completed = self
            .refresh_completed
            .load(std::sync::atomic::Ordering::Relaxed);
        if let Some((_, version)) = ring_pins {
            data["ringPinsVersion"] = json!(version);
        }
        if completed > 0 {
            data["refreshCompletedAt"] = json!(completed);
        }
        if updated > 0 {
            data["usageUpdatedAt"] = json!(updated);
        }
        // (Last: what's drawn is put together and ordered by its moments, never by their words.)
        let zone = kuvo_store::time_labels::display_zone(&self.home);
        let rail = view::word(&mut data["rail"], now, &zone);
        let cards = data["rows"].as_array_mut().into_iter().flatten()
            .filter_map(|row| view::word(&mut row["card"], now, &zone));
        if let Some(at) = cards.chain(rail).min() {
            data["wordsChangeAt"] = json!(at);
        }
        (json!({"data":data}), own_notices)
    }
}

/// How far two answers may set one reset apart.
const GO_JITTER: u64 = 2_000;

/// An OpenCode Go sign-in's month: when it starts over, and whether it's a key's.
struct GoMonth {
    at: usize,
    resets: u64,
    key: bool,
}

/// When an OpenCode Go sign-in's month starts over. A subscription's month starts the moment it
/// was bought, so this names the subscription, whoever asks: what's used, and the week and the 5
/// hours, only tell how it stood when it was read.
fn go_month(entry: &Entry) -> Option<u64> {
    if entry.account.service != Provider::Opencode || entry.account.identity.is_none() || entry.account.account.is_some() {
        return None;
    }
    let month = &entry.trails.get("monthly")?.current;
    (month.minutes == Some(43200) && month.source == super::super::readings::Source::Usage)
        .then_some(month.resets_at).flatten()
}

/// Whether two sign-ins' months are one subscription's: the same month, or one read before it
/// started over and the other after.
fn same_go_month(a: u64, b: u64, now: u64) -> bool {
    const DAY: u64 = 24 * 60 * 60_000;
    let (earlier, apart) = (a.min(b), a.abs_diff(b));
    apart <= GO_JITTER || earlier <= now && (28..=31).any(|days| apart.abs_diff(days * DAY) <= GO_JITTER)
}

/// The Go sign-ins that are one subscription, by where each is in the rows' order. Keys of one
/// month go together, and with them the one other sign-in of it. That one says which member and
/// workspace it's for, so two are never joined, and a key that could be either's is neither's.
fn one_go_plan(months: &[GoMonth], now: u64) -> Vec<Vec<usize>> {
    let mut plans = Vec::<Vec<&GoMonth>>::new();
    for month in months.iter().filter(|month| month.key) {
        match plans.iter_mut().find(|plan| plan.iter().any(|other| same_go_month(month.resets, other.resets, now))) {
            Some(plan) => plan.push(month),
            None => plans.push(vec![month]),
        }
    }
    let mut taken = BTreeSet::new();
    for plan in &mut plans {
        let mut others = months.iter().filter(|other| !other.key && plan.iter().any(|month| same_go_month(month.resets, other.resets, now)));
        if let (Some(only), None) = (others.next(), others.next())
            && taken.insert(only.at)
        {
            plan.push(only);
        }
    }
    plans.into_iter().filter(|plan| plan.len() > 1).map(|plan| plan.into_iter().map(|month| month.at).collect()).collect()
}

/// What Insights may have counted a row's usage under: a known sign-in, or the slot on the computer
/// it ran on. A row without an identity is itself a slot, so it's there just once.
pub(super) fn counted_as(row: &Value, joined: &BTreeMap<String, Vec<String>>) -> BTreeSet<String> {
    let id = row["id"].as_str().unwrap_or_default();
    let mut ids = BTreeSet::from([id.to_owned()]);
    ids.extend(joined.get(id).into_iter().flatten().cloned());
    for slot in row["boxes"].as_array().into_iter().flatten() {
        if let (Some(key), Some(provider)) = (slot["key"].as_str(), slot["provider"].as_str()) {
            ids.insert(format!("{key}/{provider}"));
        }
    }
    ids
}

/// One account's readings from several sign-ins to it, the newest accepted of each limit, by what
/// it counts (`limit_key`). They're the first one's where they agree.
pub(super) fn joined_trails<'a>(
    provider: &Provider,
    each: impl Iterator<Item = &'a BTreeMap<String, Trail>>,
    now: u64,
) -> BTreeMap<String, Trail> {
    let mut candidates = BTreeMap::<String, Vec<Trail>>::new();
    for trail in each.flat_map(BTreeMap::values).filter(|trail| trail.valid_kept()) {
        let same = candidates.entry(trail.current.limit_key()).or_default();
        let mut trail = trail.clone();
        // (The same reset, told a moment apart, so a notice of it stays the row's.)
        if let Some(first) = same.first().and_then(|first| first.current.resets_at)
            && trail.current.resets_at.is_some_and(|at| at.abs_diff(first) <= GO_JITTER)
        {
            trail.current.resets_at = Some(first);
        }
        same.push(trail);
    }
    let mut agreed = BTreeMap::new();
    reconcile_account_trails(provider, &mut agreed, &mut candidates, now);
    agreed
}

/// Gives an account the readings agreed for it, in `order`, each under its maker's ID.
fn take_trails(entry: &mut Entry, order: &[String], agreed: &BTreeMap<String, Trail>) {
    // COMPAT(2027-03-11): A former version may put the weekly limit in the primary
    // slot. Distinct semantic windows must never collide in the
    // compatibility map keyed by the maker's ID.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    entry.window_order.clear();
    entry.trails.clear();
    for semantic in order {
        let Some(trail) = agreed.get(semantic) else {
            continue;
        };
        let mut trail = trail.clone();
        if entry.account.service == Provider::Codex {
            trail.current.canonicalize_codex_slot();
        }
        if entry.trails.contains_key(&trail.current.id) {
            trail.current.id = format!("{}:{}", trail.current.id, semantic);
        }
        entry.window_order.push(trail.current.id.clone());
        entry.trails.insert(trail.current.id.clone(), trail);
    }
}

pub(super) fn level(used: f64) -> &'static str {
    if used >= 0.9 {
        "over"
    } else if used >= 0.7 {
        "near"
    } else {
        "calm"
    }
}
pub(super) fn shown(window: &Window, now: u64) -> Value {
    let mut value = json!(window);
    value["title"] = json!(window.title());
    if window.expired(now) {
        value["used"] = json!(0);
        value["expired"] = json!(true);
        value
            .as_object_mut()
            .expect("window")
            .shift_remove("resetsAt");
        value
            .as_object_mut()
            .expect("window")
            .shift_remove("amount");
    }
    value
}
pub(super) fn reconcile_account_trails(
    provider: &Provider,
    agreed: &mut BTreeMap<String, Trail>,
    candidates: &mut BTreeMap<String, Vec<Trail>>,
    now: u64,
) {
    reconcile_after_reset(provider, agreed, candidates, now, None, None);
}
/// The same, knowing when a reset was last `used` for certain. Gives whether a window started over
/// before its time without one known that `explained` it.
fn reconcile_after_reset(
    provider: &Provider,
    agreed: &mut BTreeMap<String, Trail>,
    candidates: &mut BTreeMap<String, Vec<Trail>>,
    now: u64,
    explained: Option<u64>,
    used: Option<u64>,
) -> bool {
    let mut refilled = false;
    agreed.retain(|id, _| candidates.contains_key(id));
    for (id, candidates) in candidates {
        candidates.sort_by_key(|t| t.current.read);
        for candidate in candidates {
            if let Some(current) = agreed.get_mut(id) {
                let before = current.current.clone();
                current.know_reset(used);
                current.merge_for(provider, candidate, now);
                refilled |= before.refilled_early(&current.current, explained);
            } else {
                agreed.insert(id.clone(), candidate.clone());
            }
        }
    }
    refilled
}
/// Codex can report an empty, newly anchored weekly window on one computer
/// while the other computers continue reading the same active maker window.
/// The general "reset never goes backwards" rule must not pin that empty
/// snapshot indefinitely. Require a newer direct maker read of a still-active
/// earlier window and a matching positive read from another computer. A fresh
/// empty window, an elapsed earlier window, or independently supported newer
/// window remains authoritative (including genuine resets).
pub(super) fn recover_empty_codex_week(
    agreed: &mut BTreeMap<String, Trail>,
    members: &[view::Member],
    now: u64,
) {
    use super::super::readings::Source;
    const RESET_JITTER: u64 = 5 * 60_000;
    for (id, trail) in agreed {
        let empty = &trail.current;
        let Some(empty_reset) = empty.resets_at else {
            continue;
        };
        if empty.minutes != Some(10080)
            || empty.used != 0.
            || empty.fresh(now)
            || empty_reset <= now
        {
            continue;
        }
        // Count computers, not credentials: native and engine reads on the
        // same computer do not provide independent confirmation.
        let semantic = id.as_str();
        let evidence =
            members
                .iter()
                .filter(|member| !member.entry.no_allowance())
                .flat_map(|member| {
                    member.entry.trails.values().filter_map(move |candidate| {
                        let window = &candidate.current;
                        (window.source == Source::Usage && window.limit_key() == semantic)
                            .then_some((member.computer.as_str(), member, candidate))
                    })
                })
                .collect::<Vec<_>>();
        let agrees_with_empty = evidence
            .iter()
            .filter(|(_, _, candidate)| {
                candidate
                    .current
                    .resets_at
                    .is_some_and(|reset| reset.abs_diff(empty_reset) <= RESET_JITTER)
            })
            .collect::<Vec<_>>();
        if agrees_with_empty
            .iter()
            .any(|(_, _, candidate)| candidate.current.used > 0.)
            || agrees_with_empty
                .iter()
                .map(|(key, _, _)| *key)
                .collect::<BTreeSet<_>>()
                .len()
                > 1
        {
            continue;
        }
        let Some((computer, _, current)) = evidence
            .iter()
            .filter(|(_, member, candidate)| {
                let window = &candidate.current;
                !member.away
                    && member.entry.facts.problem.is_none()
                    && window.used > 0.
                    && window.read > empty.read
                    && window.fresh(now)
                    && window.resets_at.is_some_and(|reset| {
                        reset > now && reset.saturating_add(RESET_JITTER) < empty_reset
                    })
            })
            .max_by_key(|(_, _, candidate)| candidate.current.read)
        else {
            continue;
        };
        let reset = current.current.resets_at.expect("active reset");
        if evidence.iter().any(|(other, _, candidate)| {
            *other != *computer
                && candidate.current.used > 0.
                && candidate
                    .current
                    .resets_at
                    .is_some_and(|at| at > now && at.abs_diff(reset) <= RESET_JITTER)
        }) {
            *trail = (**current).clone();
        }
    }
}

pub(super) fn ordered_trails(entry: &Entry) -> Vec<&Trail> {
    let mut seen = BTreeSet::new();
    entry
        .window_order
        .iter()
        .chain(entry.trails.keys())
        .filter(|id| seen.insert((*id).clone()))
        .filter_map(|id| {
            entry
                .trails
                .get(id)
                .filter(|trail| trail.current.valid_kept())
        })
        .collect()
}
pub(super) fn ring_spans<'a>(
    current: &[&'a Window],
    service: &Provider,
    now: u64,
) -> (Option<&'a String>, Option<&'a String>) {
    let Some(first) = current.first() else {
        return (None, None);
    };
    let mut whole = current
        .iter()
        .copied()
        .filter(|w| w.model.as_deref().is_none_or(str::is_empty))
        .collect::<Vec<_>>();
    if whole.is_empty() {
        let model = first.model.as_deref().unwrap_or_default();
        whole = current
            .iter()
            .copied()
            .filter(|w| {
                w.model
                    .as_deref()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(model)
            })
            .collect();
    }
    let plain = whole
        .iter()
        .copied()
        .filter(|w| w.name.as_deref().is_none_or(str::is_empty))
        .collect::<Vec<_>>();
    let mut lead = whole[0];
    let used = |w: &Window| if w.expired(now) { 0.0 } else { w.used };
    if *service == Provider::Antigravity {
        for w in &whole {
            if used(w) > used(lead) {
                lead = w;
            }
        }
    }
    pub(super) fn stem(id: &str) -> &str {
        id.rfind(['-', '_']).map_or(id, |at| &id[..at])
    }
    let pool = if plain.is_empty() {
        whole
            .into_iter()
            .filter(|w| stem(&w.id) == stem(&lead.id))
            .collect::<Vec<_>>()
    } else {
        plain
    };
    let (mut short, mut long): (Option<&Window>, Option<&Window>) = (None, None);
    for window in &pool {
        let Some(minutes) = window.minutes.filter(|m| *m > 0) else {
            continue;
        };
        if minutes < 1440 {
            if short.is_none_or(|old| minutes < old.minutes.unwrap_or_default()) {
                short = Some(window);
            }
        } else if long.is_none_or(|old| minutes > old.minutes.unwrap_or_default()) {
            long = Some(window);
        }
    }
    if short.is_none() && long.is_none() {
        long = pool.first().copied();
    }
    (short.map(|w| &w.id), long.map(|w| &w.id))
}
pub(super) fn project(entry: &Entry, key: &str, name: &str, now: u64) -> (Value, Value) {
    let acc = &entry.account;
    let title = entry.display_name(now);
    let ordered = ordered_trails(entry)
        .into_iter()
        .filter(|t| !entry.no_allowance() && !t.current.aged_out(now))
        .collect::<Vec<_>>();
    let mut local = json!({"provider":acc.provider,"service":acc.service,"title":title,"windows":ordered.iter().map(|t| shown(&t.current, now)).collect::<Vec<_>>()});
    if let Ok(Value::Object(mut facts)) = serde_json::to_value(&entry.facts) {
        facts.shift_remove("partial");
        facts.shift_remove("windowSetRead");
        facts.shift_remove("valuesRead");
        facts.shift_remove("goEntitlement");
        facts.shift_remove("goApiKey");
        facts.shift_remove("consecutiveFailures");
        local.as_object_mut().expect("account").extend(facts);
    }
    if let Some(plan) = entry.current_plan(now) {
        local["currentPlan"] = json!(plan);
    } else if acc.account.is_some() {
        local.as_object_mut().expect("account").shift_remove("plan");
    }
    if acc.service == Provider::Opencode
        && entry
            .facts
            .go_entitlement()
            .is_some_and(|entitlement| entitlement.ended)
    {
        local["problem"] = json!(super::super::plan_facts::Problem::new(
            super::super::plan_facts::ProblemKind::Ended,
            "Subscription ended",
        ));
    }
    let mut box_record = json!({"key":key,"name":name,"provider":acc.provider,"here":true});
    if let Some(account) = &acc.account {
        local["shortName"] = json!(kuvo_agents::accounts::short_account_name(&title));
        local["account"] = json!(account);
        local["agent"] = json!(acc.service);
        box_record["account"] = json!(account);
        box_record["agent"] = json!(acc.service);
    }
    if let Some(label) = &acc.label {
        local["label"] = json!(label);
        box_record["label"] = json!(label);
    }
    if let Some(identity) = &acc.identity {
        local["identity"] = json!(identity);
    }
    let current: Vec<_> = ordered
        .iter()
        .map(|t| &t.current)
        .filter(|w| !w.expired(now))
        .collect();
    let (short, long) = ring_spans(&current, &acc.service, now);
    let mut row = local.clone();
    let mut rings = Map::new();
    for (value, trail) in row["windows"]
        .as_array_mut()
        .expect("windows")
        .iter_mut()
        .zip(ordered)
    {
        let window = &trail.current;
        let used = if window.expired(now) {
            0.0
        } else {
            window.used
        };
        let l = level(used);
        value["level"] = json!(l);
        let span = if short == Some(&window.id) {
            Some("short")
        } else if long == Some(&window.id) {
            Some("long")
        } else {
            None
        };
        if let Some(span) = span {
            value["span"] = json!(span);
            let mut ring = json!({"window":window.id,"used":used,"level":l});
            if !window.expired(now)
                && let Some(reset) = window.resets_at
            {
                ring["resetsAt"] = json!(reset);
            }
            rings.insert(span.into(), ring);
        }
    }
    row["id"] = json!(acc.row(key));
    row["boxes"] = json!([box_record]);
    row["rings"] = json!(rings);
    let bar = match (rings.get("short"), rings.get("long")) {
        (Some(short), Some(long)) => Some(
            if short["used"].as_f64().unwrap_or(0.0) >= long["used"].as_f64().unwrap_or(0.0) {
                ("short", short)
            } else {
                ("long", long)
            },
        ),
        (Some(short), None) => Some(("short", short)),
        (None, Some(long)) => Some(("long", long)),
        _ => None,
    };
    if let Some((bar, ring)) = bar {
        row["bar"] = json!(bar);
        row["level"] = ring["level"].clone();
    }
    if rings.is_empty() {
        let balance = entry.facts.balance.as_ref().and_then(|b| {
            b.limit
                .filter(|n| *n > 0.0)
                .map(|limit| 1.0 - b.left / limit)
        });
        let extras = entry.facts.extras.iter().filter_map(|extra| match extra {
            super::super::plan_facts::Extra::Capped { amount, limit, .. } if *limit > 0.0 => {
                Some(amount / limit)
            }
            _ => None,
        });
        if let Some(used) = balance.into_iter().chain(extras).reduce(f64::max) {
            row["level"] = json!(level(used));
        }
    }
    if entry.facts.subscription_ended()
        || acc.service == Provider::Opencode
            && entry
                .facts
                .go_entitlement()
                .is_some_and(|entitlement| entitlement.ended)
    {
        row["ended"] = json!(true);
        row["windows"] = json!([]);
        row["rings"] = json!({});
        row.as_object_mut().expect("row").shift_remove("level");
        row.as_object_mut().expect("row").shift_remove("bar");
    }
    (local, row)
}
