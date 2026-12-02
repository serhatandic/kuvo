use super::{
    assignees::Assignees,
    github::Seen,
    labels,
    refs::{self, Reference, References},
    sessions::Sessions,
    status::{self, PRIORITIES, STATUSES},
    store::{COLORS, Error, Item, Store, array, limit, positive_integer},
    pages::{Answered, Totals},
    told,
};
use icu_collator::{Collator, options::CollatorOptions};
use jiff::{Timestamp, Zoned, civil::Date};
use kuvo_peers::setup_lists::View;
use kuvo_setup::{QueueLabel as Label, QueueSetup};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Default)]
pub(super) struct Query {
    pub owner: String,
    pub counts: bool,
    pub glance: bool,
    search: String,
    filters: BTreeMap<String, Vec<String>>,
    /// How far down each status (and Deleted) is listed (`rows`): all of it when not said.
    rows: Option<usize>,
    /// Further down for some (`more=done:300,removed:100`): what's been scrolled to.
    further: BTreeMap<String, usize>,
    /// What's closed, the latest closed first on each computer (`newest=1`), not in its place.
    newest: bool,
}

impl Query {
    pub fn read(path: &str) -> Self {
        let mut query = Self::default();
        let mut seen = HashSet::new();
        let text = path.split_once('?').map_or("", |(_, query)| query);
        for (key, value) in url::form_urlencoded::parse(text.as_bytes()) {
            if !seen.insert(key.clone()) {
                continue;
            }
            match key.as_ref() {
                "owner" => query.owner = value.into_owned(),
                "counts" => query.counts = value == "1",
                "glance" => query.glance = value == "1",
                "q" => query.search = limit(value.trim(), 200),
                "rows" => query.rows = value.parse().ok(),
                "newest" => query.newest = value == "1",
                "more" => {
                    query.further = value
                        .split(',')
                        .filter_map(|pair| {
                            let (status, rows) = pair.trim().split_once(':')?;
                            (!status.is_empty() && status.len() <= 40)
                                .then_some((status.to_owned(), rows.parse().ok()?))
                        })
                        .take(20)
                        .collect();
                }
                "computers" | "sources" | "owners" | "labels" | "statuses" => {
                    let mut names = HashSet::new();
                    let values = value
                        .split(',')
                        .map(str::trim)
                        .filter(|name| {
                            (key == "computers" || !name.is_empty())
                                && name.encode_utf16().count() <= 100
                                && names.insert(*name)
                        })
                        .take(50)
                        .map(str::to_owned)
                        .collect();
                    query.filters.insert(key.into_owned(), values);
                }
                _ => {}
            }
        }
        query
    }

    /// How far down status `status` (or `removed`) is listed: everything, if it isn't said.
    fn window(&self, status: &str) -> Option<usize> {
        let rows = self.rows?;
        Some(self.further.get(status).map_or(rows, |further| rows.max(*further)))
    }

    /// Whether it lists a long way down some status (or all of it): an answer that takes longer.
    pub(super) fn deep(&self) -> bool {
        self.rows.is_none_or(|rows| rows.max(self.further.values().copied().max().unwrap_or(0)) > 1_000)
    }

    /// Whether the view lists what's on the computer with this key.
    pub(super) fn asks(&self, key: &str) -> bool {
        self.filters
            .get("computers")
            .is_none_or(|keys| keys.iter().any(|each| each == key))
    }

    /// The view as asked of another computer, for its own items there.
    pub(super) fn wire(&self) -> String {
        self.peer_wire(true)
    }

    /// Older boxes cannot narrow by status. Ask for the matching rows without paging,
    /// so the selected counts can be computed here if the answer fits.
    pub(super) fn unpaged_wire(&self) -> String {
        self.peer_wire(false)
    }

    fn peer_wire(&self, paged: bool) -> String {
        let mut wire = url::form_urlencoded::Serializer::new(String::new());
        wire.append_pair("owner", &self.owner);
        if !self.search.is_empty() {
            wire.append_pair("q", &self.search);
        }
        for (filter, names) in self.filters.iter().filter(|(filter, _)| *filter != "computers") {
            wire.append_pair(filter, &names.join(","));
        }
        if self.newest {
            wire.append_pair("newest", "1");
        }
        if paged && let Some(rows) = self.rows {
            wire.append_pair("rows", &rows.to_string());
        }
        if paged && !self.further.is_empty() {
            let further = self.further.iter().map(|(status, rows)| format!("{status}:{rows}"));
            wire.append_pair("more", &further.collect::<Vec<_>>().join(","));
        }
        wire.finish()
    }

    /// Asked by another computer: its own items, whichever computer they're on there.
    pub(super) fn here_only(&mut self) {
        self.filters.remove("computers");
        self.counts = true;
        self.glance = true;
    }

    /// The same view, every status listed as far as `rows` (and as far as it was already).
    pub(super) fn paged(mut self, rows: usize, further: impl IntoIterator<Item = (String, usize)>) -> Self {
        self.rows = Some(rows);
        self.further.extend(further);
        self
    }

    pub(super) fn visible(&self, item: &Item, sessions: &Sessions) -> bool {
        self.owner == "all"
            || self.owner == item.owner
            || (self.owner.starts_with("ses_") && sessions.under(&self.owner, &item.owner))
            || item.handed_by() == Some(&self.owner)
            || item
                .handed
                .iter()
                .any(|handoff| handoff["from"].as_str() == Some(&self.owner))
            || (item.removed.is_none()
                && item
                    .sessions
                    .iter()
                    .any(|link| link["session"].as_str() == Some(&self.owner)))
    }

    fn finds(&self, item: &Item, labels: &[Label]) -> bool {
        if self.search.is_empty() {
            return true;
        }
        let mut fields = vec![item.title.clone(), item.body.clone()];
        fields.extend(item.number.map(|number| format!("#{number}")));
        fields.extend(number_aliases(item).iter().map(|alias| {
            format!(
                "#{} {}",
                alias["number"],
                alias["name"].as_str().unwrap_or_default()
            )
        }));
        if let Some(source) = item.source() {
            fields.extend(
                ["ref", "name"]
                    .iter()
                    .filter_map(|key| source[*key].as_str())
                    .map(str::to_owned),
            );
        }
        fields.extend(
            item.notes
                .iter()
                .filter_map(|note| note["text"].as_str())
                .map(str::to_owned),
        );
        fields.extend(
            labels
                .iter()
                .filter(|label| item.labels.contains(&label.id))
                .map(|label| label.name.clone()),
        );
        let search = fields.join("\n").to_lowercase();
        self.search
            .to_lowercase()
            .split_whitespace()
            .all(|word| search.contains(word))
    }

    fn includes(&self, summary: &Value, key: &str) -> bool {
        self.filters.iter().all(|(filter, names)| {
            let contains = |name: &str| names.iter().any(|each| each == name);
            match filter.as_str() {
                "computers" => summary["computer"]["key"]
                    .as_str()
                    .map_or_else(|| contains("") || contains(key), contains),
                "owners" => contains(summary["owner"].as_str().unwrap_or_default()),
                "sources" => contains(summary["source"]["kind"].as_str().unwrap_or("none")),
                "labels" => {
                    let labels = array(summary.get("labels"));
                    if labels.is_empty() {
                        contains("none")
                    } else {
                        labels.iter().filter_map(Value::as_str).any(contains)
                    }
                }
                _ => true,
            }
        })
    }

    pub(super) fn has_status_filter(&self) -> bool {
        self.filters.contains_key("statuses")
    }

    pub(super) fn includes_status(&self, status: &str) -> bool {
        self.filters.get("statuses").is_none_or(|names| names.iter().any(|name| name == status))
    }

    fn finds_told(&self, item: &Value, labels: &[Label]) -> bool {
        if self.search.is_empty() {
            return true;
        }
        let mut fields = vec![item["title"].as_str().unwrap_or_default().to_owned()];
        fields.extend(item["number"].as_f64().map(|number| format!("#{number}")));
        fields.extend(array(item.get("numberAliases")).iter().map(|alias| {
            format!(
                "#{} {}",
                alias["number"],
                alias["name"].as_str().unwrap_or_default()
            )
        }));
        for value in [
            &item["source"]["ref"],
            &item["source"]["name"],
            &item["lastNote"]["text"],
        ] {
            fields.extend(value.as_str().map(str::to_owned));
        }
        fields.extend(
            labels
                .iter()
                .filter(|label| array(item.get("labels")).iter().any(|id| id == &label.id))
                .map(|label| label.name.clone()),
        );
        let words = fields.join("\n").to_lowercase();
        self.search
            .to_lowercase()
            .split_whitespace()
            .all(|word| words.contains(word))
    }
}

#[derive(Serialize)]
pub(super) struct Owner<'a> {
    owner: &'a str,
    kind: &'static str,
    title: Option<&'a str>,
    #[serde(rename = "startedBy", skip_serializing_if = "Option::is_none")]
    started_by: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bot: Option<Value>,
}

pub(super) fn owner<'a>(
    id: &'a str,
    sessions: &'a Sessions,
    assignees: &'a Assignees,
) -> Owner<'a> {
    let bot = assignees.for_session(id);
    let (kind, title) = if id == "usr_you" {
        ("you", Some("Your own"))
    } else if id.starts_with("grp_") {
        ("group", None)
    } else if let Some(bot) = bot {
        ("bot", Some(bot.info.name.as_str()))
    } else {
        ("session", Some(sessions.title(id)))
    };
    Owner {
        owner: id,
        kind,
        title,
        started_by: sessions.started_by(id),
        bot: bot.map(|bot| json!({"id": bot.info.id, "name": bot.info.name})),
    }
}

/// A view across your computers: this one's items, and each other's as it answered for the view
/// (`answered`), else as it last told them.
pub(super) fn list(
    store: &Store,
    query: &Query,
    key: &str,
    references: &References,
    sessions: &Sessions,
    setup: Option<&QueueSetup>,
    peers: &View,
    answered: &Answered,
) -> Result<Value, Error> {
    listed(store, query, key, references, sessions, setup, peers, Some(answered))
}

/// A view of this computer's items alone, as another computer asked for it: with its counts.
pub(super) fn list_here(
    store: &Store,
    query: &Query,
    references: &References,
    sessions: &Sessions,
    setup: Option<&QueueSetup>,
    peers: &View,
) -> Result<Value, Error> {
    let mut answer = listed(store, query, "", references, sessions, setup, peers, None)?;
    let fields = answer.as_object_mut().expect("a view");
    for local in ["assignees", "colors", "computers", "pendingComputers", "statuses", "priorities", "new", "today"] {
        fields.remove(local);
    }
    Ok(answer)
}

#[allow(clippy::too_many_arguments)]
fn listed(
    store: &Store,
    query: &Query,
    key: &str,
    references: &References,
    sessions: &Sessions,
    setup: Option<&QueueSetup>,
    peers: &View,
    answered: Option<&Answered>,
) -> Result<Value, Error> {
    // (Another computer asking is shown this computer's own items: never its copy of the main's.)
    let all = if answered.is_some() { store.seen_items()? } else { store.items()? };
    let moving = store.move_fences().ok();
    let seen = Seen::read(store)?;
    let mut labels = labels::shown(store, setup)?;
    let assignees = Assignees::read(store);
    let today = Zoned::now().date();
    let mut names = HashSet::new();
    let mut owners = Vec::new();
    if query.owner != "all" {
        names.insert(query.owner.as_str());
        owners.push(json!(owner(&query.owner, sessions, &assignees)));
    }
    let visible: Vec<_> = all
        .iter()
        .filter(|item| query.visible(item, sessions))
        .collect();
    for name in visible
        .iter()
        .map(|item| item.owner.as_str())
        .chain(visible.iter().filter_map(|item| item.handed_by()))
    {
        if names.insert(name) {
            owners.push(json!(owner(name, sessions, &assignees)));
        }
    }
    let now = Timestamp::now().as_millisecond();
    let retired = setup
        .and_then(|setup| setup.labels.as_ref())
        .map_or(&[][..], |accepted| accepted.library.removed.as_slice());
    let elsewhere = match answered {
        Some(answered) => told::shown_elsewhere(
            store,
            &all,
            peers,
            &query.owner,
            sessions,
            retired,
            now,
            answered,
        )?,
        None => told::Elsewhere::default(),
    };
    for label in elsewhere.labels {
        if !labels.iter().any(|mine| mine.id == label.id) {
            labels.push(label);
        }
    }
    owners.extend(elsewhere.owners.into_iter().filter(|owner| {
        owner["owner"]
            .as_str()
            .is_some_and(|owner| !names.contains(owner))
    }));
    // A sub-item names its parent, and a parent how many of its sub-items are done, so a list
    // nests them.
    let parents = super::refs::parents(&all);
    let mut subs: std::collections::HashMap<&str, (usize, usize)> = std::collections::HashMap::new();
    for (child, parent) in &parents {
        let done = all.iter().any(|item| item.id == *child && item.status == "done");
        let count = subs.entry(*parent).or_default();
        count.0 += usize::from(done);
        count.1 += 1;
    }
    let mut labels_open: BTreeMap<String, usize> =
        labels.iter().map(|label| (label.id.clone(), 0)).collect();
    let mut open_total = 0;
    let mut count_open = |ids: Vec<&str>| {
        open_total += 1;
        for id in ids {
            if let Some(count) = labels_open.get_mut(id) {
                *count += 1;
            }
        }
    };
    for item in &visible {
        if item.removed.is_some() {
            continue;
        }
        // The list uses the effective status of a GitHub item, not its saved lane.
        let open = if let Some(source) = item.source() {
            let mut row = json!({"status": item.status, "source": source});
            seen.apply(references, &mut row);
            row["status"].as_str().is_some_and(|id| !status::closed(id))
        } else {
            !status::closed(&item.status)
        };
        if open {
            count_open(item.labels.iter().map(String::as_str).collect());
        }
    }
    for row in &elsewhere.items {
        if row["computer"]["key"].as_str().is_some_and(|key| elsewhere.answered.contains_key(key)) {
            continue;
        }
        let open = if row.get("source").is_some() {
            let mut row = row.clone();
            seen.apply(references, &mut row);
            row["status"].as_str().is_some_and(|id| !status::closed(id))
        } else {
            row["status"].as_str().is_some_and(|id| !status::closed(id))
        };
        if open {
            count_open(array(row.get("labels")).iter().filter_map(Value::as_str).collect());
        }
    }
    // Older computers do not supply unnarrowed totals. Keep their existing view/counts
    // intact, but don't present a filtered or incomplete count as the whole queue.
    let complete_open = elsewhere.answered.values().all(|totals| totals.open_total.is_some())
        && elsewhere.computers.iter().all(|computer| computer["untold"].as_u64().unwrap_or_default() == 0);
    for totals in elsewhere.answered.values() {
        open_total += totals.open_total.unwrap_or_default();
        for (id, count) in &totals.labels_open {
            if let Some(total) = labels_open.get_mut(id) {
                *total += count;
            }
        }
    }
    let mut items = Vec::new();
    let mut removed = Vec::new();
    for item in visible
        .into_iter()
        .filter(|item| query.finds(item, &labels))
    {
        let mut row = summary(item, today, references, &seen, sessions, &assignees);
        if let Some(parent) = parents.get(item.id.as_str()) {
            row["parent"] = (*parent).into();
        }
        if let Some((done, count)) = subs.get(item.id.as_str()) {
            row["subItems"] = json!({"done": done, "all": count});
        }
        if moving.as_ref().map_or_else(
            || peers.local.ownership.frozen.contains(&item.owner),
            |fences| !fences.permits(&item.owner, |_| true),
        ) {
            held(&mut row);
        }
        row["labels"] = json!(
            item.labels
                .iter()
                .filter(|id| labels.iter().any(|label| label.id == **id))
                .collect::<Vec<_>>()
        );
        if !query.includes(&row, key) {
            continue;
        }
        if let Some(stamp) = &item.removed {
            removed.push((stamp.at, row));
        } else {
            items.push(row);
        }
    }
    let remote = |mut row: Value| {
        seen.apply(references, &mut row);
        row.as_object_mut().expect("peer item").remove("handedFrom");
        let away = elsewhere.computers.iter().any(|computer| {
            computer["key"] == row["computer"]["key"] && computer.get("away").is_some()
        });
        row["can"] = can_elsewhere(&row, peers, away, true);
        row["labels"] = json!(
            array(row.get("labels"))
                .iter()
                .filter(|id| labels.iter().any(|label| **id == label.id))
                .collect::<Vec<_>>()
        );
        if row.get("removed").is_none()
            && row["status"]
                .as_str()
                .is_some_and(|status| !status::closed(status))
            && row["due"]
                .as_str()
                .and_then(|due| due.parse::<Date>().ok())
                .is_some_and(|date| date < today)
        {
            row["overdue"] = true.into();
        }
        row
    };
    // (A computer that answered searched its own items, their notes and descriptions too.)
    let answered_by = |row: &Value| {
        row["computer"]["key"]
            .as_str()
            .is_some_and(|key| elsewhere.answered.contains_key(key))
    };
    let keep_remote = |row: &Value| {
        (answered_by(row) || query.finds_told(row, &labels)) && query.includes(row, key)
    };
    items.extend(elsewhere.items.into_iter().filter(keep_remote).map(remote));
    removed.extend(
        elsewhere
            .removed
            .into_iter()
            .filter(keep_remote)
            .map(remote)
            .map(|row| (row["removed"]["at"].as_f64().unwrap_or_default(), row)),
    );
    let place = |item: &Value| {
        STATUSES
            .iter()
            .position(|status| item["status"].as_str() == Some(status.id))
            .unwrap_or(99)
    };
    let computer = |item: &Value| {
        item.get("computer").map_or_else(
            || "0".to_owned(),
            |computer| {
                format!(
                    "1 {} {}",
                    computer["name"].as_str().unwrap_or_default(),
                    computer["key"].as_str().unwrap_or_default()
                )
            },
        )
    };
    let collation = Collator::try_new(Default::default(), CollatorOptions::default())
        .expect("the root collation is compiled in");
    items.sort_by(|left, right| {
        place(left)
            .cmp(&place(right))
            .then_with(|| collation.compare(&computer(left), &computer(right)))
            .then_with(|| {
                if !query.newest || !left["status"].as_str().is_some_and(status::closed) {
                    return std::cmp::Ordering::Equal;
                }
                let closed = |row: &Value| row["doneAt"].as_f64().unwrap_or_else(|| row["updated"]["at"].as_f64().unwrap_or_default());
                closed(right).total_cmp(&closed(left))
            })
            .then_with(|| {
                left["order"]
                    .as_f64()
                    .unwrap_or_default()
                    .total_cmp(&right["order"].as_f64().unwrap_or_default())
            })
    });
    removed.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut removed: Vec<_> = removed.into_iter().map(|(_, row)| row).collect();
    // Counted whole: each computer that answered counted its own.
    // Chip counts include the other statuses, while the list and its other counts do not.
    let mut chip_statuses: BTreeMap<String, usize> =
        STATUSES.iter().map(|status| (status.id.to_owned(), 0)).collect();
    for row in &items {
        if !answered_by(row) {
            if let Some(id) = row["status"].as_str() {
                *chip_statuses.entry(id.to_owned()).or_default() += 1;
            }
        }
    }
    for totals in elsewhere.answered.values() {
        for (id, count) in &totals.statuses {
            *chip_statuses.entry(id.clone()).or_default() += count;
        }
    }
    items.retain(|row| query.includes_status(row["status"].as_str().unwrap_or_default()));
    if !query.includes_status("removed") {
        removed.clear();
    }
    let mut counted = counts(
        &items,
        &removed,
        &labels,
        key,
        &elsewhere.computers,
        &elsewhere.answered,
    );
    // Each status listed as far down as the view asks, and how many more it has.
    let mut more = BTreeMap::<String, usize>::new();
    let mut listed = BTreeMap::<String, usize>::new();
    items.retain(|row| {
        let status = row["status"].as_str().unwrap_or_default();
        let shown = listed.entry(status.to_owned()).or_default();
        let keep = query.window(status).is_none_or(|rows| *shown < rows);
        *shown += usize::from(keep);
        keep
    });
    if let Some(rows) = query.window("removed") {
        removed.truncate(rows);
    }
    for (status, all) in counted["statuses"].as_object().into_iter().flatten() {
        let left = (all.as_u64().unwrap_or_default() as usize)
            .saturating_sub(listed.get(status).copied().unwrap_or_default());
        if left > 0 {
            more.insert(status.clone(), left);
        }
    }
    counted["selected_statuses"] = counted["statuses"].clone();
    counted["open_matching"] = json!(chip_statuses.iter()
        .filter(|(id, _)| !status::closed(id))
        .map(|(_, count)| count)
        .sum::<usize>());
    counted["statuses"] = json!(chip_statuses);
    if complete_open {
        counted["labels_open"] = json!(labels_open);
        counted["open_total"] = json!(open_total);
    }
    let deleted = (counted["removed"].as_u64().unwrap_or_default() as usize)
        .saturating_sub(removed.len());
    if deleted > 0 {
        more.insert("removed".into(), deleted);
    }
    let mut answer = json!({
        "owner": query.owner, "statuses": STATUSES, "priorities": PRIORITIES,
        "labels": labels, "colors": COLORS, "assignees": assignees.rows(),
        "new": { "status": "todo", "priority": "normal" }, "today": today.to_string(),
        "items": items, "owners": owners, "removed": removed, "computers": elsewhere.computers, "pendingComputers": elsewhere.pending,
    });
    if query.counts {
        answer["counts"] = counted;
    }
    if !more.is_empty() {
        answer["more"] = json!(more);
    }
    if !query.search.is_empty() {
        answer["q"] = query.search.as_str().into();
    }
    if !query.filters.is_empty() {
        answer["filters"] = json!(query.filters);
    }
    Ok(answer)
}

/// Narrow an older computer's page here, if it contains every selected row. Its
/// status counts already include search and labels, but not the requested statuses.
pub(super) fn narrow_legacy_page(page: &mut super::pages::Page, query: &Query) -> bool {
    let expected: usize = page.totals.statuses.iter()
        .filter(|(id, _)| query.includes_status(id))
        .map(|(_, count)| count)
        .sum();
    page.items.retain(|row| query.includes_status(row["status"].as_str().unwrap_or_default()));
    if !query.includes_status("removed") {
        page.removed.clear();
    }
    let deleted = if query.includes_status("removed") { page.totals.removed } else { 0 };
    if page.items.len() != expected || page.removed.len() != deleted {
        return false;
    }
    let Ok(mut selected) = serde_json::from_value::<Totals>(counts(
        &page.items, &page.removed, &page.labels, "", &[], &BTreeMap::new(),
    )) else {
        return false;
    };
    selected.selected_statuses = Some(std::mem::take(&mut selected.statuses));
    selected.statuses = std::mem::take(&mut page.totals.statuses);
    page.totals = selected;
    true
}

/// A view's counts, of every row it has, each computer's that answered for it as it counted them.
fn counts<'a>(
    items: &'a [Value],
    removed: &[Value],
    labels: &'a [Label],
    key: &'a str,
    computers: &'a [Value],
    answered: &'a BTreeMap<String, Totals>,
) -> Value {
    let mut by_status: BTreeMap<&str, usize> =
        STATUSES.iter().map(|status| (status.id, 0)).collect();
    let mut by_priority: BTreeMap<&str, usize> =
        PRIORITIES.iter().map(|priority| (priority.id, 0)).collect();
    let mut by_label: BTreeMap<&str, usize> =
        labels.iter().map(|label| (label.id.as_str(), 0)).collect();
    let mut sources = BTreeMap::<&str, usize>::new();
    let mut by_computer = BTreeMap::from([(key, 0)]);
    by_computer.extend(
        computers
            .iter()
            .filter_map(|computer| computer["key"].as_str())
            .map(|key| (key, 0)),
    );
    let mut open = 0;
    let answering = |row: &Value| {
        row["computer"]["key"]
            .as_str()
            .is_some_and(|key| answered.contains_key(key))
    };
    let mut deleted = removed.iter().filter(|row| !answering(row)).count();
    for row in items.iter().filter(|row| !answering(row)) {
        *by_computer
            .entry(row["computer"]["key"].as_str().unwrap_or(key))
            .or_default() += 1;
        if let Some(status) = row["status"].as_str() {
            *by_status.entry(status).or_default() += 1;
            open += usize::from(!status::closed(status));
        }
        if let Some(priority) = row["priority"].as_str() {
            *by_priority.entry(priority).or_default() += 1;
        }
        for label in array(row.get("labels")).iter().filter_map(Value::as_str) {
            *by_label.entry(label).or_default() += 1;
        }
        if let Some(source) = row["source"]["kind"].as_str() {
            *sources.entry(source).or_default() += 1;
        }
    }
    for (computer, totals) in answered {
        let add = |counts: &mut BTreeMap<&'a str, usize>, from: &'a BTreeMap<String, usize>| {
            for (name, count) in from {
                *counts.entry(name.as_str()).or_default() += count;
            }
        };
        add(&mut by_status, totals.selected_statuses.as_ref().unwrap_or(&totals.statuses));
        add(&mut by_priority, &totals.priorities);
        add(&mut by_label, &totals.labels);
        add(&mut sources, &totals.sources);
        *by_computer.entry(computer.as_str()).or_default() += totals.all();
        open += totals.open;
        deleted += totals.removed;
    }
    // (When each Needs you item here last changed: the queue's badge counts all of them, not the
    // page listed.)
    let needs_you_at: Vec<i64> = items
        .iter()
        .filter(|row| !answering(row) && row["computer"].is_null() && row["status"] == "needs-you")
        .filter_map(|row| row["updated"]["at"].as_f64().map(|at| at as i64))
        .collect();
    json!({
        "open": open, "statuses": by_status, "priorities": by_priority, "labels": by_label,
        "sources": sources, "computers": by_computer, "removed": deleted, "needsYouAt": needs_you_at,
    })
}

pub(super) fn number_aliases(item: &Item) -> Vec<Value> {
    array(item.saved.get("numberAliases"))
        .iter()
        .filter_map(|alias| {
            let setup = alias["setup"].as_str()?.strip_prefix("set_")?;
            let number = positive_integer(&alias["number"]).filter(|n| *n < 1_000_000.0)?;
            let name = limit(alias["name"].as_str()?, 100);
            (setup.len() == 22
                && setup
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-')))
            .then(|| json!({"setup": alias["setup"], "name": name, "number": number}))
        })
        .collect()
}

pub(super) fn summary(
    item: &Item,
    today: Date,
    references: &References,
    seen: &Seen,
    sessions: &Sessions,
    assignees: &Assignees,
) -> Value {
    let mut row = json!({
        "id": item.id, "owner": item.owner, "title": item.title, "status": item.status, "order": item.order,
        "priority": item.priority, "labels": item.labels,
        "sessions": item.sessions.iter().filter_map(|link| {
            let id = link["session"].as_str()?;
            let mut row = json!({"session": id, "title": assignees.title(sessions, id),
                "working": item.removed.is_none() && !status::closed(&item.status) && sessions.running(id)});
            // (Which computer the conversation is on: the main keeps links from every computer.)
            if let Some(computer) = link["computer"].as_str() {
                row["computer"] = computer.into();
            }
            Some(row)
        }).collect::<Vec<_>>(),
        "noteCount": item.notes.len(), "fileCount": item.files.len(), "linkCount": item.links.len(),
        "created": item.created, "updated": item.updated,
    });
    if let Some(number) = item.number {
        // (A whole number, as one: a client reads `1`, not `1.0`.)
        row["number"] = json!(number as u64);
    } else if item.source().is_none() {
        row["numberPending"] = true.into();
    }
    let aliases = number_aliases(item);
    if !aliases.is_empty() {
        row["numberAliases"] = json!(aliases);
    }
    if let Some(wanted) = item.saved.get("wanted").and_then(positive_integer) {
        row["wanted"] = json!(wanted as u64);
    }
    if let Some(assignee) = item.saved.get("assignee")
        && let (Some(kind @ ("bot" | "agent")), Some(id)) =
            (assignee["kind"].as_str(), assignee["id"].as_str())
        && (1..=80).contains(&id.len())
        && id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'.' | b'-'))
    {
        row["assignee"] = assignees.named(kind, id);
    }
    if let Some(due) = item.saved.get("due").and_then(Value::as_str).map(str::trim)
        && due.len() == 10
        && let Ok(date) = due.parse::<Date>()
        && date.to_string() == due
    {
        row["due"] = due.into();
        if date < today && item.removed.is_none() && !status::closed(&item.status) {
            row["overdue"] = true.into();
        }
    }
    if let Some(progress) = item.saved.get("progress").and_then(Value::as_object) {
        let fields: Map<_, _> = progress
            .iter()
            .filter(|(name, value)| {
                (name.as_str() == "value" && value.is_number())
                    || (name.as_str() == "note" && value.is_string())
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        row["progress"] = fields.into();
    }
    if let Some(note) = item.notes.last() {
        row["lastNote"] = note.clone();
    }
    if let Some(owner) = item.handed_by() {
        row["handedBy"] = owner.into();
    }
    if let Some(source) = item.source() {
        row["source"] = source.clone();
    }
    let handing = item.saved.get("handing").filter(|handing| {
        handing["id"].as_str().is_some_and(|id| {
            id.strip_prefix("wqh_").is_some_and(|tail| {
                (8..=40).contains(&tail.len())
                    && tail
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
            })
        }) && handing["to"].as_str().is_some_and(super::store::owner_id)
            && handing["key"].is_string()
            && handing["at"].is_number()
    });
    if let Some(handing) = handing {
        row["handing"] =
            json!({"to": handing["to"], "name": handing["name"].as_str().unwrap_or_default()});
    }
    if let Some(done) = item.saved.get("doneAt").filter(|done| done.is_number()) {
        row["doneAt"] = done.clone();
    }
    if let Some(removed) = &item.removed {
        row["removed"] = json!(removed);
    }
    if item.waiting {
        // (Made on this computer while the main is away: it's made there once it's back.)
        row["waitingFor"] = item.saved.get("waitingFor").cloned().unwrap_or_default();
    }
    seen.apply(references, &mut row);
    row["can"] = can(&row);
    if item.waiting && item.saved.get("waitingFixed") == Some(&Value::Bool(true)) {
        // (An agent's item the main hasn't made yet: its id is the main's to give.)
        let why = format!("Waiting for {}", row["waitingFor"].as_str().unwrap_or_default());
        row["can"] = json!({"edit":false,"set":false,"assign":false,"close":false,"delete":false,"restore":false,"attach":false,"why":why});
    }
    row
}

pub(super) fn mutation(item: &Item, assignees: &Assignees) -> Value {
    let mut row = summary(
        item,
        Zoned::now().date(),
        &References::new(),
        &Seen::default(),
        &Sessions::default(),
        assignees,
    );
    row["mentionTargets"] = json!(array(
        item.saved
            .get("mentionIndex")
            .and_then(|index| index.get("targets"))
    ));
    json!({"item": row})
}

pub(super) fn detail(
    item: &Item,
    all: &[Item],
    far: &[Value],
    references: &References,
    seen: &Seen,
    sessions: &Sessions,
    assignees: &Assignees,
) -> Value {
    let mut row = summary(
        item,
        Zoned::now().date(),
        references,
        seen,
        sessions,
        assignees,
    );
    let index = item.saved.get("mentionIndex").unwrap_or(&Value::Null);
    row["body"] = json!(item.body);
    row["notes"] = json!(
        item.notes
            .iter()
            .enumerate()
            .map(|(at, note)| {
                let mut note = note.clone();
                note["mentions"] = json!(bound_mentions(&index["notes"][at]));
                note
            })
            .collect::<Vec<_>>()
    );
    row["events"] = json!(item.events);
    row["files"] = json!(item.files);
    row["links"] = json!(item.links);
    row["handed"] = json!(item.handed);
    row["itemRelations"] = json!(refs::relations(item, all, far));
    row["bodyMentions"] = json!(bound_mentions(&index["body"]));
    row["canLinkItems"] = (item.removed.is_none() && row.get("handing").is_none()).into();
    json!({"item": row})
}

fn bound_mentions(value: &Value) -> Vec<&Value> {
    array(Some(value))
        .iter()
        .filter(|range| {
            range["item"].as_str().is_some_and(super::store::item_id)
                && ["start", "end", "number"]
                    .iter()
                    .all(|key| range[key].is_number())
        })
        .collect()
}

fn ref_facts(item: &Item, today: Date, references: &References, seen: &Seen) -> Value {
    let row = summary(
        item,
        today,
        references,
        seen,
        &Sessions::default(),
        &Assignees::default(),
    );
    ref_summary(&row)
}

fn ref_summary(row: &Value) -> Value {
    let mut facts = Map::new();
    for key in [
        "id",
        "number",
        "numberPending",
        "numberAliases",
        "source",
        "seen",
        "struck",
        "closesOn",
        "title",
        "status",
        "owner",
        "computer",
    ] {
        if let Some(value) = row.get(key) {
            facts.insert(key.into(), value.clone());
        }
    }
    if row.get("removed").is_some() {
        facts.insert("removed".into(), true.into());
    }
    facts.into()
}

pub(super) fn references<'a>(
    items: &[Item],
    far: &[Value],
    parser: &References,
    seen: &Seen,
    listed: impl IntoIterator<Item = &'a str>,
) -> Value {
    let today = Zoned::now().date();
    let mut found = Map::new();
    let mut aliases = Map::new();
    for text in listed
        .into_iter()
        .map(str::trim)
        .filter(|text| !text.is_empty() && text.encode_utf16().count() <= 300)
        .take(200)
    {
        let reference = parser.parse(text);
        let item = reference
            .as_ref()
            .and_then(|reference| parser.find(items, reference));
        let across = if item.is_none_or(|item| item.removed.is_some()) {
            reference.as_ref().and_then(|reference| {
                far.iter()
                    .filter(|row| parser.names_summary(row, reference))
                    .max_by(|a, b| {
                        a["updated"]["at"]
                            .as_f64()
                            .unwrap_or_default()
                            .total_cmp(&b["updated"]["at"].as_f64().unwrap_or_default())
                    })
            })
        } else {
            None
        };
        let facts = across
            .map(ref_summary)
            .or_else(|| item.map(|item| ref_facts(item, today, parser, seen)));
        found.insert(text.into(), facts.unwrap_or(Value::Null));
        if let Some(Reference::Number {
            number,
            setup: None,
        }) = reference
        {
            let matches: Vec<_> = items
                .iter()
                .filter(|item| {
                    number_aliases(item)
                        .iter()
                        .any(|alias| alias["number"].as_f64() == Some(f64::from(number)))
                })
                .map(|item| ref_facts(item, today, parser, seen))
                .chain(
                    far.iter()
                        .filter(|item| {
                            array(item.get("numberAliases"))
                                .iter()
                                .any(|alias| alias["number"].as_f64() == Some(f64::from(number)))
                        })
                        .map(ref_summary),
                )
                .collect();
            if !matches.is_empty() {
                aliases.insert(text.into(), matches.into());
            }
        }
    }
    let mut answer = json!({"refs": found});
    if !aliases.is_empty() {
        answer["aliases"] = aliases.into();
    }
    answer
}

pub(super) fn can_elsewhere(row: &Value, peers: &View, away: bool, client: bool) -> Value {
    let key = row["computer"]["key"]
        .as_str()
        .and_then(kuvo_wire::keys::decode_exact::<32>);
    let has = |feature| key.is_some_and(|key| peers.advertises(&key, feature));
    let there = row["computer"]["name"].as_str().unwrap_or("Its computer");
    let blocked = if away {
        Some(format!(
            "{there} isn't answering now (it may be asleep, off or offline): it can be changed once it's back."
        ))
    } else if !client || !has("work-queue.forward") {
        Some(format!("It's on {there}: change it there."))
    } else {
        None
    };
    if let Some(why) = blocked {
        return json!({"edit":false,"set":false,"assign":false,"close":false,"delete":false,"restore":false,"attach":false,"why":why});
    }
    let mut can = can(row);
    can["assign"] = false.into();
    can["attach"] = (can["attach"] == true && has("work-queue.attachments")).into();
    can
}

pub(super) fn held(row: &mut Value) {
    row["can"] = json!({"edit":false,"set":false,"assign":false,"close":false,"delete":false,"restore":false,"attach":false,"why":"Its conversation is moving to another computer: it can be changed once it's there."});
    if row.get("canLinkItems").is_some() {
        row["canLinkItems"] = false.into();
    }
}

fn can(row: &Value) -> Value {
    let mut can = json!({"edit": false, "set": false, "assign": false, "close": false, "delete": false, "restore": false, "attach": false});
    if row.get("removed").is_some() {
        can["restore"] = true.into();
        can["why"] = "It's deleted: bring it back to change it.".into();
    } else if let Some(handing) = row.get("handing") {
        let name = handing["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or("a conversation");
        can["delete"] = true.into();
        can["why"] = format!("It's on its way to {name} on another computer: it can be changed there once it's arrived.").into();
    } else if row.get("source").is_some() {
        let open = row.get("keptIn").is_none();
        can["set"] = open.into();
        can["assign"] = open.into();
        can["delete"] = true.into();
        can["why"] = if open {
            "Its title, its description and closing it are GitHub's."
        } else {
            "It's closed on GitHub: it's back where it stood once it's reopened there."
        }
        .into();
    } else {
        for field in ["edit", "set", "assign", "close", "delete", "attach"] {
            can[field] = true.into();
        }
    }
    can
}
