use super::{
    assignees::Assignees,
    github::Seen,
    labels,
    refs::{self, Reference, References},
    sessions::Sessions,
    status::{self, PRIORITIES, STATUSES},
    store::{COLORS, Error, Item, Store, array, limit, positive_integer},
    told,
};
use icu_collator::{Collator, options::CollatorOptions};
use jiff::{Zoned, civil::Date};
use kuvo_peers::setup_lists::View;
use kuvo_setup::{QueueLabel as Label, QueueSetup};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

pub(super) mod worded;
mod history;
mod nesting;
mod owners;
pub(super) use owners::{changed as owners_changed, shown as conversations_shown};
mod related;
mod rows;
use rows::Row;
#[cfg(test)]
pub(super) use rows::made;

/// The labels filter for items without a label (`labels=none`): a label's id is always `lbl_…`.
pub(crate) const NO_LABEL: &str = "none";

#[derive(Default)]
pub(super) struct Query {
    pub owner: String,
    pub counts: bool,
    pub glance: bool,
    /// The item numbers a chat names. Even an empty selection must stay narrow.
    numbers: Option<HashSet<u32>>,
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
                "items" if path.trim_start_matches('/').starts_with("kuvo/work-queue?") => {
                    query.numbers = Some(value.split(',').take(50).filter_map(|n| n.parse().ok()).collect());
                }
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
        if !query.glance {
            query.numbers = None;
        }
        query
    }

    /// The whole list, as the app keeps it on screen and reads it again by itself: not a
    /// conversation's own items, nor what a search or a filter leaves.
    pub(super) fn is_whole_list(&self) -> bool {
        self.owner == "all" && self.search.is_empty() && self.filters.is_empty() && self.numbers.is_none()
    }

    /// How far down status `status` (or `removed`) is listed: everything, if it isn't said.
    fn window(&self, status: &str) -> Option<usize> {
        let rows = self.rows?;
        Some(self.further.get(status).map_or(rows, |further| rows.max(*further)))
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
        let mut fields = vec![item.title.clone(), item.body.to_string()];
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
            item.notes()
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

    fn includes(&self, row: &Row<'_>, key: &str, owners: &owners::Owners<'_>) -> bool {
        self.filters.iter().all(|(filter, names)| {
            let contains = |name: &str| names.iter().any(|each| each == name);
            match filter.as_str() {
                "computers" => row.computer.as_ref()
                    .map_or_else(|| contains("") || contains(key), |computer| contains(&computer.key)),
                // (One of `ownerFilters` by its id, or an item's `owner` as it is.)
                "owners" => {
                    let (owner, sessions, assignee) = row.whose();
                    contains(owner)
                        || owners
                            .of(owner, sessions, assignee)
                            .into_iter()
                            .any(contains)
                }
                "sources" => contains(row.source.as_deref().unwrap_or("none")),
                "labels" if row.labels.is_empty() => contains(NO_LABEL),
                "labels" => row.labels.iter().any(|label| contains(label)),
                _ => true,
            }
        })
    }

    /// What the list says when it lists nothing (#5622), for what narrows it: the words searched
    /// for, one status picked, the label whose list it is, the filters on. `any`: whether anything
    /// at all is there before the statuses are picked.
    fn empty(&self, labels: &[Label], any: bool) -> String {
        let list = |key: &str| self.filters.get(key).map(Vec::as_slice).unwrap_or_default();
        let statuses: Vec<&str> = list("statuses").iter().map(String::as_str).filter(|status| *status != "removed").collect();
        let filtered = ["sources", "owners", "computers"].iter().any(|key| !list(key).is_empty());
        let label = list("labels").first().map(|id| labels.iter().find(|label| label.id == *id).map(|label| label.name.as_str()));
        let status = |id: &str| STATUSES.iter().find(|status| status.id == id).map_or_else(|| id.to_owned(), |status| status.name.to_owned());
        if list("labels").first().is_some_and(|id| id == NO_LABEL) {
            return match () {
                _ if !self.search.is_empty() => format!("Nothing matches “{}”.", self.search),
                _ if filtered || !statuses.is_empty() => "Nothing matches.".into(),
                _ => "Every open item has a label.".into(),
            };
        }
        match (label, statuses.as_slice()) {
            (Some(None), _) => "This label isn’t in the Work Queue any more.".into(),
            _ if !self.search.is_empty() => format!("Nothing matches “{}”.", self.search),
            (None, [id]) if !filtered => format!("Nothing is {} now.", status(id)),
            (Some(Some(name)), [id]) if !filtered => format!("Nothing with the label {name} is {} now.", status(id)),
            _ if filtered || !statuses.is_empty() => "Nothing matches.".into(),
            (None, _) if !any => "Nothing in the Work Queue yet. Add an item with +, or let your agents add theirs as they work.".into(),
            (None, _) => "Nothing is open now.".into(),
            (Some(Some(name)), _) if any => format!("Nothing with the label {name} is open now."),
            (Some(Some(name)), _) => format!("Nothing has the label {name} yet."),
        }
    }

    fn includes_status(&self, status: &str) -> bool {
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

/// A view of the Work Queue: what this computer lists (the main's queue, or its copy of it), and
/// the items of a computer that hasn't sent its own to the main yet, as it last told them.
#[allow(clippy::too_many_arguments)]
pub(super) fn list(
    store: &Store,
    query: &Query,
    key: &str,
    references: &References,
    sessions: &Sessions,
    setup: Option<&QueueSetup>,
    peers: &View,
) -> Result<Value, Error> {
    #[cfg(test)]
    rows::made(store, 1, 0);
    let all = store.items()?;
    let seen = Seen::read(store)?;
    let mut labels = labels::shown(store, setup)?;
    let assignees = Assignees::read(store);
    // Keep the local calendar date, not a numeric epoch.
    let today = Zoned::now().date();
    let mut names = HashSet::new();
    let mut owners = Vec::new();
    if query.owner != "all" {
        names.insert(query.owner.as_str());
        owners.push(json!(owner(&query.owner, sessions, &assignees)));
    }
    let visible: Vec<_> = all
        .iter()
        .filter(|item| query.numbers.as_ref().is_none_or(|numbers| {
            item.removed.is_none() && item.number.is_some_and(|n| numbers.contains(&(n as u32)))
        }))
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
    let now = kuvo_store::now_ms();
    let retired = setup
        .and_then(|setup| setup.labels.as_ref())
        .map_or(&[][..], |accepted| accepted.library.removed.as_slice());
    let mut elsewhere = told::items_elsewhere(store, &all, peers, &query.owner, sessions, retired, now)?;
    if let Some(numbers) = &query.numbers {
        elsewhere.items.retain(|row| row["number"].as_f64().is_some_and(|n| numbers.contains(&(n as u32))));
        elsewhere.removed.clear();
    }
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
    let filed = owners::Owners::read(&assignees, sessions, peers, now);
    // Who the Owner filter lists: each whose item is in the view, whatever narrows it.
    let mut whose = HashSet::<&str>::new();
    if !query.glance {
        for item in &visible {
            let assignee = item.saved.get("assignee").unwrap_or(&Value::Null);
            whose.extend(filed.of(&item.owner, &item.sessions, assignee));
        }
        for row in elsewhere.items.iter().chain(&elsewhere.removed) {
            whose.extend(filed.of(row["owner"].as_str().unwrap_or_default(), array(row.get("sessions")), &row["assignee"]));
        }
    }
    // A sub-item names its parent, and a parent how many of its sub-items are done, so a list
    // nests them.
    let parents = super::refs::parents(&all);
    let mut subs: HashMap<&str, (usize, usize)> = HashMap::new();
    for parent in parents.values() {
        subs.entry(*parent).or_default().1 += 1;
    }
    let done: HashSet<&str> = all.iter()
        .filter(|item| item.status == "done" && parents.contains_key(item.id.as_str()))
        .map(|item| item.id.as_str()).collect();
    for child in done {
        subs.entry(parents[child]).or_default().0 += 1;
    }
    // Sidebar counts are of the owner's whole queue, not the current search or filters.
    let mut labels_open: BTreeMap<&str, usize> =
        labels.iter().map(|label| (label.id.as_str(), 0)).collect();
    let mut open_total = 0;
    // (Open items without a label: in none of the labels' rows, they have one of their own.)
    let mut no_label_open = 0;
    if query.counts {
        for item in &visible {
            if item.removed.is_some() {
                continue;
            }
            // Use the effective status, including a closure read from GitHub.
            if !status::closed(&rows::standing(item, references, &seen).status) {
                open_total += 1;
                let mut labelled = false;
                for id in &item.labels {
                    if let Some(count) = labels_open.get_mut(id.as_str()) {
                        *count += 1;
                        labelled = true;
                    }
                }
                no_label_open += usize::from(!labelled);
            }
        }
        // Only pre-migration computers can still have a separate, last-told list.
        for row in &elsewhere.items {
            let mut row = row.clone();
            seen.apply(references, &mut row);
            if row["status"].as_str().is_some_and(|id| !status::closed(id)) {
                open_total += 1;
                let mut labelled = false;
                for id in array(row.get("labels")).iter().filter_map(Value::as_str) {
                    if let Some(count) = labels_open.get_mut(id) {
                        *count += 1;
                        labelled = true;
                    }
                }
                no_label_open += usize::from(!labelled);
            }
        }
    }
    let mut items = Vec::new();
    let mut removed = Vec::new();
    for item in visible
        .into_iter()
        .filter(|item| query.finds(item, &labels))
    {
        let row = Row::of(item, parents.get(item.id.as_str()).copied(), &labels, references, &seen);
        if !query.includes(&row, key, &filed) {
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
        row["can"] = can_elsewhere(&row, peers, away);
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
    // (An older computer's rows come whole: there are none once it's updated.)
    let keep_remote = |row: &Value| query.finds_told(row, &labels) && query.includes(&Row::told(row.clone()), key, &filed);
    items.extend(elsewhere.items.into_iter().filter(keep_remote).map(remote).map(Row::told));
    removed.extend(
        elsewhere
            .removed
            .into_iter()
            .filter(keep_remote)
            .map(remote)
            .map(|row| (row["removed"]["at"].as_f64().unwrap_or_default(), Row::told(row))),
    );
    // Count chips before the status narrowing, and everything else after it.
    let mut chip_statuses: BTreeMap<&str, usize> =
        STATUSES.iter().map(|status| (status.id, 0)).collect();
    for row in items.iter().filter(|row| !row.status.is_empty()) {
        *chip_statuses.entry(&row.status).or_default() += 1;
    }
    let open_matching: usize = chip_statuses.iter()
        .filter(|(id, _)| !status::closed(id))
        .map(|(_, count)| count)
        .sum();
    let chip_statuses = json!(chip_statuses);
    items.retain(|row| query.includes_status(&row.status));
    if !query.includes_status("removed") {
        removed.clear();
    }
    let collation = Collator::try_new(Default::default(), CollatorOptions::default())
        .expect("the root collation is compiled in");
    items.sort_by(|left, right| {
        left.place
            .cmp(&right.place)
            .then_with(|| match (&left.computer, &right.computer) {
                (Some(left), Some(right)) => collation.compare(&left.words, &right.words),
                (left, right) => left.is_some().cmp(&right.is_some()),
            })
            .then_with(|| {
                if !query.newest || !status::closed(&left.status) {
                    return std::cmp::Ordering::Equal;
                }
                right.closed.total_cmp(&left.closed)
            })
            .then_with(|| left.order.total_cmp(&right.order))
    });
    removed.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut removed: Vec<_> = removed.into_iter().map(|(_, row)| row).collect();
    // Counted whole, before each status is cut to as far down as the view asks.
    let mut counted = counts(&items, removed.len(), &labels, key, &elsewhere.computers);
    counted["lanes"] = nesting::lanes(&items.iter().map(Row::spot).collect::<Vec<_>>(), &counted["statuses"]);
    // Each status listed as far down as the view asks, and how many more it has.
    let mut more = BTreeMap::<String, usize>::new();
    let mut listed = BTreeMap::<String, usize>::new();
    items.retain(|row| {
        let shown = match listed.get_mut(row.status.as_ref()) {
            Some(shown) => shown,
            None => listed.entry(row.status.clone().into_owned()).or_default(),
        };
        let keep = query.window(&row.status).is_none_or(|rows| *shown < rows);
        *shown += usize::from(keep);
        keep
    });
    if let Some(rows) = query.window("removed") {
        removed.truncate(rows);
    }
    // Only now is a full row made, for each that's sent.
    let full = |row: Row<'_>| {
        let item = match row.full {
            rows::Full::Told(row) => return row,
            rows::Full::Of(item) => item,
        };
        #[cfg(test)]
        rows::made(store, 0, 1);
        let mut full = summary(item, today, references, &seen, sessions, &assignees);
        if let Some(parent) = row.parent {
            full["parent"] = parent.into();
        }
        if let Some((done, count)) = subs.get(item.id.as_str()) {
            full["subItems"] = json!({"done": done, "all": count});
        }
        full["labels"] = json!(row.labels);
        full
    };
    let mut items: Vec<Value> = items.into_iter().map(full).collect();
    let removed: Vec<Value> = removed.into_iter().map(full).collect();
    nesting::place(&mut items);
    for (status, all) in counted["statuses"].as_object().into_iter().flatten() {
        let left = (all.as_u64().unwrap_or_default() as usize)
            .saturating_sub(listed.get(status).copied().unwrap_or_default());
        if left > 0 {
            more.insert(status.clone(), left);
        }
    }
    counted["selected_statuses"] = counted["statuses"].clone();
    counted["statuses"] = chip_statuses;
    counted["open_matching"] = json!(open_matching);
    // Count what this box knows, just as for the other counts. An older peer's incomplete
    // summary still reports its untold rows separately; it must not blank the sidebar.
    counted["labels_open"] = json!(labels_open);
    counted["no_label_open"] = json!(no_label_open);
    counted["open_total"] = json!(open_total);
    let deleted = (counted["removed"].as_u64().unwrap_or_default() as usize)
        .saturating_sub(removed.len());
    if deleted > 0 {
        more.insert("removed".into(), deleted);
    }
    // (The sidebar's count is of the whole queue here, whatever narrows this list.)
    if query.counts {
        counted["badge"] = json!(super::badge::count(&super::badge::needs_you(&all), super::badge::opened(store)?));
    }
    let any = counted["statuses"].as_object().is_some_and(|counts| counts.values().any(|count| count.as_u64().unwrap_or_default() > 0));
    let empty = query.empty(&labels, any);
    // A chip and its card need the names on these rows, never the picker catalogues.
    let assignee_rows = if query.numbers.is_some() {
        let used: HashSet<_> = items.iter().flat_map(|row| array(row.get("labels"))).filter_map(Value::as_str).collect();
        labels.retain(|label| used.contains(label.id.as_str()));
        owners.retain(|owner| items.iter().any(|row| row["owner"] == owner["owner"]));
        elsewhere.computers.clear();
        elsewhere.pending.clear();
        Vec::new()
    } else {
        assignees.rows()
    };
    let mut answer = json!({
        "empty": empty,
        "owner": query.owner, "statuses": STATUSES, "priorities": PRIORITIES,
        "labels": labels, "colors": COLORS, "assignees": assignee_rows,
        "new": { "status": "todo", "priority": "normal" }, "today": today.to_string(),
        "items": null, "owners": null, "removed": null, "computers": elsewhere.computers, "pendingComputers": elsewhere.pending,
    });
    // These rows are already JSON. Serializing through json! would copy each one.
    answer["items"] = Value::Array(items);
    answer["owners"] = Value::Array(owners);
    answer["removed"] = Value::Array(removed);
    if !query.glance {
        answer["ownerFilters"] = filed.choices(&whose).into();
    }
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

/// A view's counts, of every row it has.
fn counts<'a>(
    items: &'a [Row<'a>],
    deleted: usize,
    labels: &'a [Label],
    key: &'a str,
    computers: &'a [Value],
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
    for row in items {
        *by_computer
            .entry(row.computer.as_ref().map_or(key, |computer| &computer.key))
            .or_default() += 1;
        if !row.status.is_empty() {
            *by_status.entry(&row.status).or_default() += 1;
            open += usize::from(!status::closed(&row.status));
        }
        if !row.priority.is_empty() {
            *by_priority.entry(&row.priority).or_default() += 1;
        }
        for label in &row.labels {
            *by_label.entry(label).or_default() += 1;
        }
        if let Some(source) = row.source.as_deref() {
            *sources.entry(source).or_default() += 1;
        }
    }
    // (When each Needs you item here last changed: the queue's badge counts all of them, not the
    // page listed.)
    let needs_you_at: Vec<i64> = items
        .iter()
        .filter(|row| row.computer.is_none() && row.status == "needs-you")
        .filter_map(|row| match &row.full {
            rows::Full::Of(item) => Some(item.needs_you_at()),
            rows::Full::Told(_) => None,
        })
        .collect();
    json!({
        "open": open, "statuses": by_status, "priorities": by_priority, "labels": by_label,
        "sources": sources, "computers": by_computer, "removed": deleted, "needsYouAt": needs_you_at,
    })
}

/// The status an item has now, with a closure read from GitHub.
pub(super) fn status_now<'a>(item: &'a Item, references: &References, seen: &Seen) -> Cow<'a, str> {
    rows::standing(item, references, seen).status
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

/// Whether a linked session is on the item itself: it said so (`working: true`) or it was started
/// for it, and hasn't put it down since (In review, Waiting, handed on). Only then is the item at
/// work while that session works; a handed or merely linked item names who it's for (#812).
/// (A link kept before `onIt`, or by an older computer: its session's last word on the item was
/// that it started, or it was started for the item since it was linked.)
pub(super) fn on_it(item: &Item, link: &Value) -> bool {
    if let Some(said) = link["onIt"].as_bool() {
        return said;
    }
    let Some(session) = link["session"].as_str() else {
        return false;
    };
    let since = link["since"].as_f64().unwrap_or_default();
    item.inferred.iter().any(|(id, at)| id == session && *at == since)
}

pub(super) fn participated(events: &[Value], session: &str, since: f64) -> bool {
    let mut last = None;
    for event in events.iter().rev() {
        match event["kind"].as_str() {
            Some("done") => break,
            Some("linked") if event["to"] == session
                && event["at"].as_f64().unwrap_or_default() >= since => return true,
            Some(kind @ ("started" | "stopped")) if last.is_none()
                && event["session"].as_str().or_else(|| event["by"]["session"].as_str()) == Some(session) => {
                last = Some(kind);
            }
            _ => {}
        }
    }
    last == Some("started")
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
                "working": item.removed.is_none() && !status::closed(&item.status) && on_it(item, link)
                    && sessions.at_work(id)});
            // (Which computer the conversation is on: the main keeps links from every computer.)
            if let Some(computer) = link["computer"].as_str() {
                row["computer"] = computer.into();
            }
            Some(row)
        }).collect::<Vec<_>>(),
        "noteCount": item.notes().len(), "fileCount": item.files.len(), "linkCount": item.links.len(),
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
    if let Some(note) = item.notes().last() {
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
        // Use the local calendar date to classify this item.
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

#[allow(clippy::too_many_arguments)]
pub(super) fn detail(
    item: &Item,
    all: &[Arc<Item>],
    far: &[Value],
    references: &References,
    seen: &Seen,
    sessions: &Sessions,
    assignees: &Assignees,
    labels: &[Label],
) -> Value {
    // Keep the local calendar date, not a numeric epoch.
    let today = Zoned::now().date();
    let mut row = summary(
        item,
        today,
        references,
        seen,
        sessions,
        assignees,
    );
    let index = item.saved.get("mentionIndex").unwrap_or(&Value::Null);
    row["body"] = json!(item.body);
    let mut notes = item.notes().to_vec();
    super::items::notes::identify(
        &item.id,
        &mut notes,
        item.saved.get("noteSequence").and_then(Value::as_u64).unwrap_or(0),
    );
    row["notes"] = json!(
        notes
            .into_iter()
            .enumerate()
            .map(|(at, mut note)| {
                note["mentions"] = json!(bound_mentions(&index["notes"][at]));
                note
            })
            .collect::<Vec<_>>()
    );
    row["events"] = Value::Array(item.events().into_owned());
    row["files"] = json!(item.files);
    row["links"] = json!(item.links);
    row["handed"] = json!(item.handed);
    row["itemRelations"] = json!(related::once(refs::relations(item, all, far)));
    row["bodyMentions"] = json!(bound_mentions(&index["body"]));
    row["canLinkItems"] = (item.removed.is_none() && row.get("handing").is_none()).into();
    row["canEditNotes"] = (item.removed.is_none()
        && row.get("handing").is_none()
        && item.saved.get("waitingFixed") != Some(&Value::Bool(true))).into();
    row["activity"] = activity(&row, all, labels, today);
    if let Some(finish) = finish(row["can"]["close"].as_bool() == Some(true), &item.status) {
        row["finish"] = finish;
    }
    json!({"item": row})
}

/// A page's main button: the first closed status (Done), where the item can be closed and isn't
/// in it already.
fn finish(can_close: bool, status: &str) -> Option<Value> {
    let finish = STATUSES.iter().find(|each| each.closed).filter(|each| can_close && each.id != status)?;
    Some(json!({"status": finish.id, "title": format!("Mark {}", finish.name)}))
}

/// An item's history in words, with its comments, as its page lists it (#5622): another item it
/// names by its `#n` (else its title), as its links or this queue know it.
pub(super) fn activity(row: &Value, all: &[Arc<Item>], labels: &[Label], today: Date) -> Value {
    let named = |id: &str| {
        let named = |number: Option<f64>, title: &str| number.map_or_else(|| title.to_owned(), |number| format!("#{number}"));
        row["itemRelations"].as_array().into_iter().flatten().find(|relation| relation["id"] == id)
            .map(|relation| named(relation["number"].as_f64(), relation["title"].as_str().unwrap_or_default()))
            .or_else(|| all.iter().find(|each| each.id == id).map(|each| named(each.number, &each.title)))
    };
    json!(history::activity(row, &history::Names { labels, item: &named, today }))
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
    items: &[Arc<Item>],
    far: &[Value],
    parser: &References,
    seen: &Seen,
    listed: impl IntoIterator<Item = &'a str>,
) -> Value {
    // Keep the local calendar date, not a numeric epoch.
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

/// What can be done to an item only another computer's last summary shows: nothing, until that
/// computer has sent its items to the main (#5340).
pub(super) fn can_elsewhere(row: &Value, peers: &View, away: bool) -> Value {
    let key = row["computer"]["key"].as_str().and_then(kuvo_wire::keys::decode_exact::<32>);
    let there = row["computer"]["name"].as_str().unwrap_or("Its computer");
    let why = if away {
        format!("{there} isn't answering now (it may be asleep, off or offline): it can be changed once it's back and has sent its items to the main computer.")
    } else if key.is_some_and(|key| peers.advertises(&key, super::items::MOVE_FEATURE)) {
        format!("It's on its way to the main computer from {there}: it can be changed in a moment.")
    } else {
        format!("{there} needs the latest version of Kuvo: it can be changed once {there} is updated and has sent its items to the main computer.")
    };
    json!({"edit":false,"set":false,"assign":false,"close":false,"delete":false,"restore":false,"attach":false,"why":why})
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

#[cfg(test)]
mod words_tests {
    use super::*;

    fn label(id: &str, name: &str) -> Label {
        Label { id: id.into(), name: name.into(), color: "blue".into() }
    }

    #[test]
    fn an_empty_list_says_what_narrowed_it() {
        let labels = [label("lbl_a", "Design")];
        let empty = |query: &str, any: bool| Query::read(&format!("kuvo/work-queue?owner=all&{query}")).empty(&labels, any);
        assert_eq!(empty("labels=lbl_gone", true), "This label isn’t in the Work Queue any more.");
        assert_eq!(empty("q=zzz&statuses=todo", true), "Nothing matches “zzz”.");
        assert_eq!(empty("statuses=todo", true), "Nothing is Todo now.");
        assert_eq!(empty("statuses=todo,removed", true), "Nothing is Todo now.");
        assert_eq!(empty("labels=lbl_a&statuses=done", true), "Nothing with the label Design is Done now.");
        assert_eq!(empty("sources=github&statuses=todo", true), "Nothing matches.");
        assert_eq!(empty("statuses=todo,done", true), "Nothing matches.");
        assert_eq!(empty("owners=usr_you", true), "Nothing matches.");
        assert_eq!(empty("", false), "Nothing in the Work Queue yet. Add an item with +, or let your agents add theirs as they work.");
        assert_eq!(empty("", true), "Nothing is open now.");
        assert_eq!(empty("labels=lbl_a", true), "Nothing with the label Design is open now.");
        assert_eq!(empty("labels=lbl_a", false), "Nothing has the label Design yet.");
    }

    #[test]
    fn the_main_button_closes_an_item_that_can_be_closed_and_isnt() {
        assert_eq!(finish(true, "todo"), Some(json!({"status": "done", "title": "Mark Done"})));
        assert_eq!(finish(true, "canceled"), Some(json!({"status": "done", "title": "Mark Done"})));
        assert_eq!(finish(true, "done"), None);
        assert_eq!(finish(false, "todo"), None);
    }
}
