use std::{
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Error, Item, Kind, Result, items, signed::Writer};

const DAY: u64 = 86_400_000;
const RETENTION: u64 = 365 * DAY;

pub(super) struct Activity {
    home: PathBuf,
    file: PathBuf,
    pruned: u64,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Entry {
    id: String,
    at: u64,
    what: Action,
    #[serde(skip_serializing_if = "Option::is_none")]
    item: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    item_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<Kind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bot_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    holder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ambiguous: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    site: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    program: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    how: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Action {
    Used,
    Asked,
    Allowed,
    Declined,
    Refused,
    Added,
    Changed,
    Removed,
    Granted,
    Ungranted,
    Paused,
    Resumed,
    Shown,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Filter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
}

impl Filter {
    pub(super) fn from_path(path: &str) -> Self {
        let query = path.split_once('?').map_or("", |(_, query)| query);
        let mut filter = Self::default();
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            match key.as_ref() {
                "item" if filter.item.is_none() => filter.item = Some(value.into_owned()),
                "bot" if filter.bot.is_none() => filter.bot = Some(value.into_owned()),
                "session" if filter.session.is_none() => filter.session = Some(value.into_owned()),
                "before" if filter.before.is_none() => filter.before = value.parse().ok().filter(|n: &f64| n.is_finite()),
                "limit" if filter.limit.is_none() => filter.limit = value.parse().ok().filter(|n: &f64| n.is_finite()),
                _ => (),
            }
        }
        filter
    }
    pub(super) fn page_size(&self) -> usize {
        self.limit.filter(|limit| *limit != 0.0 && limit.is_finite()).unwrap_or(100.0).clamp(1.0, 500.0) as usize
    }
}

impl Activity {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.into(),
            file: home.join("box/vault/activity.jsonl"),
            pruned: 0,
        }
    }

    pub fn note(&mut self, entry: Entry) -> Result<()> {
        let _writer = Writer::acquire(&self.home)?;
        self.note_locked(&entry)
    }

    /// The same writer lock covers the mutation's redo record and its activity.
    /// A retry after an interrupted append seals the existing entry, rather
    /// than giving one mutation two activity rows.
    pub(super) fn note_locked(&mut self, entry: &Entry) -> Result<()> {
        let lines = self.read()?;
        let already = lines.iter().find(|saved| saved.id == entry.id);
        if let Some(saved) = already {
            if saved != entry {
                return Err(Error::refused(409, "The vault's kept activity conflicts with its transaction."));
            }
            kuvo_store::files::seal_file(&self.file)
                .map_err(|error| Error::disk("Couldn't seal the vault's activity.", error))?;
        } else {
            self.append(entry)
                .map_err(|error| Error::disk("Couldn't keep the vault's activity.", error))?;
        }
        if entry.at.saturating_sub(self.pruned) > DAY {
            let all = || lines.iter().chain(already.is_none().then_some(entry));
            if all().any(|saved| entry.at.saturating_sub(saved.at) >= RETENTION) {
                let mut kept = Vec::new();
                for saved in all().filter(|saved| entry.at.saturating_sub(saved.at) < RETENTION) {
                    write_entry(&mut kept, saved).expect("vault entries serialize");
                }
                kuvo_store::files::write_secret(&self.file, &kept).map_err(|error| {
                    Error::disk("Couldn't prune the vault's activity.", error)
                })?;
            }
            self.pruned = entry.at;
        }
        Ok(())
    }

    /// The same for many, in one write.
    pub(super) fn notes_locked(&mut self, entries: &[Entry]) -> Result<()> {
        let kept = self.read()?;
        let known: std::collections::HashMap<&str, &Entry> = kept.iter().map(|saved| (saved.id.as_str(), saved)).collect();
        let mut fresh = Vec::with_capacity(entries.len());
        for entry in entries {
            match known.get(entry.id.as_str()) {
                Some(saved) if *saved != entry => return Err(Error::refused(409, "The vault's kept activity conflicts with its transaction.")),
                Some(_) => {}
                None => fresh.push(entry),
            }
        }
        if fresh.is_empty() {
            return match entries.is_empty() {
                true => Ok(()),
                false => kuvo_store::files::seal_file(&self.file).map_err(|error| Error::disk("Couldn't seal the vault's activity.", error)),
            };
        }
        // (The journal takes a line at a time: many come with the file written anew.)
        let now = fresh.iter().map(|entry| entry.at).max().unwrap_or_default();
        let mut all = Vec::new();
        for entry in kept.iter().filter(|saved| now.saturating_sub(saved.at) < RETENTION).chain(fresh) {
            write_entry(&mut all, entry).expect("vault entries serialize");
        }
        kuvo_store::files::write_secret(&self.file, &all).map_err(|error| Error::disk("Couldn't keep the vault's activity.", error))
    }

    /// Refuse malformed complete rows before publishing any mutation intent.
    pub(super) fn check(&self, pending: &[Entry]) -> Result<()> {
        let mut by_id = std::collections::HashMap::<&str, Vec<&Entry>>::new();
        for entry in pending {
            by_id.entry(&entry.id).or_default().push(entry);
        }
        if self.read()?.iter().any(|saved| by_id.get(saved.id.as_str()).is_some_and(|given| given.iter().any(|entry| **entry != *saved))) {
            return Err(Error::refused(409, "The vault's kept activity conflicts with its transaction."));
        }
        Ok(())
    }

    fn append(&self, entry: &Entry) -> std::io::Result<()> {
        let mut bytes = Vec::new();
        write_entry(&mut bytes, entry)?;
        kuvo_store::files::append_journal_record(&self.file, &bytes)
    }

    fn read(&self) -> Result<Vec<Entry>> {
        let Some(bytes) = kuvo_store::files::read(&self.file)
            .map_err(|error| Error::disk("Couldn't read the vault's activity.", error))? else {
            return Ok(Vec::new());
        };
        let mut entries = Vec::new();
        for line in kuvo_store::files::complete_journal_prefix(&bytes).split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
            let saved: Value = serde_json::from_slice(line)
                .map_err(|_| Error::refused(409, "The vault's activity can't be read."))?;
            super::signed::validate_version(saved.get("formatVersion"), 1, "Vault activity")?;
            let entry = serde_json::from_value(saved)
                .map_err(|_| Error::refused(409, "The vault's activity can't be read."))?;
            entries.push(entry);
        }
        Ok(entries)
    }

    pub fn list(&self, filter: Filter, by: &str, now: u64) -> Result<Vec<Value>> {
        let mut entries = self.read()?;
        entries.retain(|entry| {
            let matches = |asked: Option<&str>, kept: Option<&str>| {
                asked
                    .filter(|asked| !asked.is_empty())
                    .is_none_or(|asked| kept == Some(asked))
            };
            now.saturating_sub(entry.at) < RETENTION
                && matches(filter.item.as_deref(), entry.item.as_deref())
                && matches(filter.bot.as_deref(), entry.bot.as_deref())
                && matches(filter.session.as_deref(), entry.session.as_deref())
                && filter
                    .before
                    .filter(|before| *before != 0.0)
                    .is_none_or(|before| (entry.at as f64) < before)
        });
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.at));
        let limit = filter.page_size();
        Ok(entries
            .into_iter()
            .take(limit)
            .map(|mut entry| {
                let mine = entry.by.take();
                if mine.is_none() {
                    entry.client = None;
                }
                let mut shown = serde_json::to_value(entry).expect("vault entries serialize");
                if mine.as_deref() == Some(by) {
                    shown["mine"] = Value::Bool(true);
                }
                shown
            })
            .collect())
    }
}

impl Entry {
    pub fn agent(
        what: Action,
        item: Option<&Item>,
        caller: &super::identity::Identity,
        place: &super::broker::Where,
        how: Option<&str>,
        by: Option<&str>,
        now: u64,
    ) -> Result<Self> {
        Ok(Self {
            id: items::new_id("a_")?,
            at: now,
            what,
            item: item.map(|item| item.id.clone()),
            item_name: item.map(|item| item.name.clone()),
            kind: item.map(|item| item.kind),
            bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
            bot_name: caller.bot.as_ref().map(|bot| bot.name.clone()),
            session: (!caller.root.is_empty()).then(|| caller.root.clone()),
            session_name: caller.name.clone(),
            holder: caller.holder.clone(),
            ambiguous: caller.ambiguous.then_some(true),
            client: by.map(|_| "Mac".into()),
            by: by.map(str::to_owned),
            site: place.site.clone(),
            program: place.program.clone(),
            how: how.map(str::to_owned),
            why: place.why.as_ref().map(|why| items::one_line(why, 300)),
        })
    }

    pub fn client(
        what: Action,
        item: Option<&Item>,
        bot: Option<String>,
        how: Option<String>,
        by: String,
        now: u64,
    ) -> Result<Self> {
        Ok(Self {
            id: items::new_id("a_")?,
            at: now,
            what,
            item: item.map(|item| item.id.clone()),
            item_name: item.map(|item| item.name.clone()),
            kind: item.map(|item| item.kind),
            bot,
            bot_name: None,
            session: None,
            session_name: None,
            holder: None,
            ambiguous: None,
            client: Some("Mac".into()),
            by: Some(by),
            site: None,
            program: None,
            how,
            why: None,
        })
    }
}

fn write_entry(bytes: &mut Vec<u8>, entry: &Entry) -> std::io::Result<()> {
    let mut value = serde_json::to_value(entry)?;
    value["formatVersion"] = Value::from(1);
    serde_json::to_writer(&mut *bytes, &value)?;
    bytes.push(b'\n');
    Ok(())
}
