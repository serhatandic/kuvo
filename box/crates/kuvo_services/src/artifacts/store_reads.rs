//! Reading the store: versions, lists, timelines and what it holds.
use super::*;
use crate::artifacts::{
    OutputOrder, OutputsAsk, OutputsPage, kinds::matches_output_kind,
    routes::{compare_output_order, order_of, row_of},
};

impl StoreInner {
    pub(super) fn bytes(&self, id: &str, n: u64) -> Option<Option<Vec<u8>>> {
        let version = self.artifacts.get(id).ok()??.versions.into_iter().find(|v| v.n == n)?;
        if !version.kept || version.reason.is_some_and(NoCopy::is_private) { return Some(None); }
        let hash = version.hash.as_deref().filter(|h| h.starts_with("sha256:"))?;
        let Ok(bytes) = fs::read(self.copy_path(hash)) else { return Some(None) };
        let valid = bytes.len() as u64 == version.size
            && format!("sha256:{}", hex::encode(Sha256::digest(&bytes))) == hash;
        Some(valid.then_some(bytes))
    }

    pub(super) fn file_of<'a>(&'a self, artifact: &'a Artifact) -> &'a str {
        self.files.get(&artifact.id).map(String::as_str).unwrap_or(&artifact.path)
    }

    pub(super) fn matches(artifact: &Artifact, scope: &Scope) -> bool {
        scope.kind.is_none_or(|k| artifact.kind == k)
            && (scope.pinned != Some(true) || artifact.pinned.is_some())
            && scope.session.as_ref().is_none_or(|s| artifact.where_.sessions.contains(s))
            && scope.bot.as_ref().is_none_or(|b| artifact.where_.bots.contains(b))
            && scope.group.as_ref().is_none_or(|g| artifact.where_.groups.contains(g))
            && scope.project.as_deref().is_none_or(|p| {
                artifact.where_.project.as_deref() == Some(p) || strip_folder_prefix(&artifact.path, p).is_some()
            })
    }

    pub(super) fn list(&self, scope: &Scope, limit: usize, before: Option<&str>) -> (Vec<Summary>, Option<String>) {
        let (mut seen, mut artifacts) = (HashSet::new(), Vec::new());
        let after: Option<Vec<&str>> = before.map(|b| b.split('|').collect());
        self.artifacts.read_values(scope, true, |rows| {
            for artifact in rows {
                if !Self::matches(&artifact, scope) || !artifact.versions.iter().any(|v| v.before != Some(true)) {
                    continue;
                }
                if !seen.insert(self.file_of(&artifact).to_owned()) { continue; }
                if artifact.pinned.is_some() {
                    if before.is_none() { artifacts.push(make_summary(artifact)); }
                    continue;
                }
                if artifacts.len() >= limit && !artifacts.iter().any(|item| item.header.pinned.is_none()) {
                    return (artifacts, None);
                }
                if let Some(after) = &after && later(&[&artifact.updated, &artifact.id], after) <= 0 {
                    continue;
                }
                if artifacts.len() >= limit {
                    let next = {
                        let last = artifacts.last().unwrap();
                        format!("{}|{}", last.header.updated, last.header.id)
                    };
                    return (artifacts, Some(next));
                }
                artifacts.push(make_summary(artifact));
            }
            (artifacts, None)
        }).unwrap_or_default()
    }

    pub(super) fn session_outputs(&self, sessions: Option<&[String]>) -> Vec<Summary> {
        let scopes: Vec<Scope> = match sessions {
            Some(list) => list.iter().map(|s| Scope { session: Some(s.clone()), ..Default::default() }).collect(),
            None => vec![Scope::default()],
        };
        let (mut seen, mut found) = (HashSet::new(), Vec::new());
        for scope in scopes {
            let _ = self.artifacts.read_values(&scope, false, |rows| {
                for artifact in rows {
                    if seen.insert(artifact.id.clone())
                        && !artifact.where_.sessions.is_empty()
                        && artifact.versions.iter().any(|v| v.before != Some(true))
                    {
                        found.push(artifact);
                    }
                }
            });
        }
        self.one_each(found).into_iter().map(make_summary).collect()
    }

    /// One record of each file, as `list` keeps it: of records that are one file by two paths
    /// (reached through a link, recorded before the record named each file one way), the pinned
    /// one, else the latest changed. It keeps every conversation the others were made in.
    fn one_each(&self, artifacts: Vec<Artifact>) -> Vec<Artifact> {
        let first = |a: &Artifact| (a.pinned.is_some(), a.updated.clone(), a.id.clone());
        let mut kept: Vec<Artifact> = Vec::with_capacity(artifacts.len());
        let mut by_file: HashMap<String, usize> = HashMap::new();
        for artifact in artifacts {
            let file = self.file_of(&artifact).to_owned();
            let Some(&at) = by_file.get(&file) else {
                by_file.insert(file, kept.len());
                kept.push(artifact);
                continue;
            };
            let mut other = artifact;
            if first(&other) > first(&kept[at]) { std::mem::swap(&mut other, &mut kept[at]); }
            let sessions = &mut kept[at].header.where_.sessions;
            for session in other.header.where_.sessions {
                if !sessions.contains(&session) { sessions.push(session); }
            }
        }
        kept
    }

    /// Keep only the requested newest page. A caller doing a Library backfill
    /// projects it to handovers; unrelated versions occupy just their rank key.
    pub(super) fn timeline<T>(&self, scope: &Scope, limit: usize, before: Option<&str>, mut project: impl FnMut(&ArtifactHeader, Version) -> T) -> (Vec<T>, Option<String>) {
        let after: Option<Vec<&str>> = before.map(|b| b.split('|').collect());
        let mut entries = std::collections::BTreeMap::new();
        let _ = self.artifacts.read_values(scope, false, |rows| {
            for artifact in rows {
                if !Self::matches(&artifact, scope) { continue; }
                let header = artifact.header;
                for version in artifact.versions {
                    if version.before == Some(true) { continue; }
                    let padded = format!("{:09}", version.n);
                    if let Some(after) = &after && later(&[&version.at, &header.id, &padded], after) <= 0 { continue; }
                    if scope.group.as_deref().is_some_and(|g| version.group.as_ref().map(|x| x.id.as_str()) != Some(g)) { continue; }
                    if scope.bot.as_deref().is_some_and(|b| {
                        version.by.bot.as_deref() != Some(b)
                            && !(version.by.kind != WhoKind::Agent && header.where_.bots.iter().any(|x| x == b))
                    }) { continue; }
                    if scope.session.as_deref().is_some_and(|s| version.turn.as_ref().map(|t| t.session.as_str()) != Some(s)) { continue; }
                    if scope.by.as_deref().is_some_and(|b| version.by.bot.as_deref() != Some(b)) { continue; }
                    let key = (version.at.clone(), header.id.clone(), padded);
                    if entries.len() > limit && entries.first_key_value().is_some_and(|(oldest, _)| &key <= oldest) { continue; }
                    entries.insert(key, project(&header, version));
                    if entries.len() > limit.saturating_add(1) { entries.pop_first(); }
                }
            }
        });
        let has_more = entries.len() > limit;
        if has_more { entries.pop_first(); }
        let next = has_more.then(|| entries.first_key_value().map(|((at, id, n), _)| format!("{at}|{id}|{n}"))).flatten();
        (entries.into_values().rev().collect(), next)
    }

    pub(super) fn storage(&self) -> Result<StorageInfo, StoreError> {
        let older = self.artifacts.older()?.iter().map(|(_, _, _, s)| *s).sum();
        let (free, floor) = self.policy.space();
        Ok(StorageInfo { copies: self.artifacts.copy_bytes()?, older, budget: self.budget(), free, floor, low: free < floor })
    }
}

impl StoreInner {
    /// One record of each file in the order a page lists them, including records
    /// of a file reached through more than one path. Returns whether the
    /// selection stays valid until the next database change.
    pub(super) fn ordered_outputs(&self, sessions: Option<&[String]>, words: &[String], kind: Option<Kind>, mut take: impl FnMut(Summary)) -> Result<bool, StoreError> {
        // Pictures found and not recorded yet take the places they'll have once they are.
        let mut waiting = self.waiting_outputs(sessions, kind)?;
        let by_kind = kind.is_some();
        waiting.sort_by(|a, b| place(a, by_kind).cmp(&place(b, by_kind)));
        let unrecorded: HashSet<String> = waiting.iter().map(|summary| summary.header.id.clone()).collect();
        let mut files = HashSet::new();
        let mut stable = self.pictures.is_empty();
        let mut list = |summary: Summary| -> Result<(), StoreError> {
            let header = &summary.header;
            // The conversation owns the actual attachment. When retention removes it,
            // an unpinned reference with no saved copy is no longer a listed picture.
            if !summary.latest.kept && summary.latest.via.iter().any(|via| via == "attachment") {
                stable = false;
                match fs::symlink_metadata(&header.path) {
                    Ok(meta) if meta.is_file() => {},
                    Ok(_) => return Ok(()),
                    Err(error) if is_not_found(&error) => return Ok(()),
                    Err(error) => return Err(error.into()),
                }
            }
            if header.where_.sessions.is_empty()
                || !words.iter().all(|word| header.path.to_lowercase().contains(word))
                || !files.insert(self.files.get(&header.id).unwrap_or(&header.path).clone())
            {
                return Ok(());
            }
            take(summary);
            Ok(())
        };
        self.artifacts.ordered(sessions, words, kind, |summary| {
            #[cfg(test)]
            OUTPUTS_READ.set(OUTPUTS_READ.get() + 1);
            if unrecorded.contains(&summary.header.id) { return Ok(()); }
            while waiting.last().is_some_and(|next| place(next, by_kind) > place(&summary, by_kind)) {
                if let Some(next) = waiting.pop() { list(next)?; }
            }
            list(summary)
        })?;
        while let Some(next) = waiting.pop() { list(next)?; }
        Ok(stable)
    }
}

/// Where an output stands in a page, as the database orders them: the greatest first.
fn place(summary: &Summary, by_kind: bool) -> (bool, &str, &str) {
    (!by_kind && summary.header.pinned.is_some(), summary.header.updated.as_str(), summary.header.id.as_str())
}

/// Just the order and counts of one selection. The store is the only writer.
pub(super) struct OutputIndex {
    selection: OutputsAsk,
    changes: u64,
    keys: Vec<Rank>,
    images: usize,
}

// Keep the computer's name once even when thousands of ranks share it.
struct Rank {
    id: String,
    pinned: i64,
    updated: f64,
}

impl Rank {
    fn order(&self, computer: &str) -> OutputOrder {
        (self.pinned, self.updated, format!("{computer}:{}", self.id), computer.to_owned())
    }
}

impl ArtifactStore {
    pub(crate) fn outputs_page(&self, ask: &OutputsAsk, words: &[String], limit: usize) -> Result<OutputsPage, StoreError> {
        self.ensure_history()?;
        let Some(inner) = self.deferred.inner.get() else {
            return Ok(OutputsPage { total: Some(0), image_total: Some(0), ..Default::default() });
        };
        let mut store = inner.lock().unwrap();
        let selection = OutputsAsk { before: None, ..ask.clone() };
        let changes = store.artifacts.0.total_changes();
        if let Some(index) = &store.outputs
            && index.changes == changes && index.selection == selection && store.pictures.is_empty()
        {
            let start = ask.before.as_ref().map_or(0, |before| {
                index.keys.partition_point(|key| !compare_output_order(&key.order(&ask.computer), before).is_gt())
            });
            let rest = &index.keys[start..];
            let mut artifacts = Vec::new();
            for key in rest.iter().take(limit) {
                #[cfg(test)]
                OUTPUTS_READ.set(OUTPUTS_READ.get() + 1);
                artifacts.push(row_of(store.artifacts.output(&key.id)?));
            }
            return Ok(OutputsPage {
                artifacts, more: rest.len() > limit, total: Some(index.keys.len()), image_total: Some(index.images),
            });
        }

        // Count and deduplicate once across all pages. A file whose presence
        // depends on disk, or a picture waiting to be recorded, needs a fresh look.
        store.outputs = None;
        let mut keys = Vec::new();
        let mut bytes = 0;
        let mut ordered = true;
        let mut previous = None;
        let mut artifacts = Vec::new();
        let (mut total, mut images, mut more) = (0, 0, false);
        const MAX_BYTES: usize = 8 * 1024 * 1024;
        let stable = store.ordered_outputs(ask.sessions.as_deref(), words, ask.kind, |summary| {
            let row = row_of(summary);
            let key = order_of(&row, &ask.computer, ask.kind);
            total += 1;
            if matches_output_kind(Kind::Image, row.kind, &row.name) { images += 1; }
            bytes += std::mem::size_of::<Rank>() + row.id.len();
            if bytes <= MAX_BYTES {
                keys.push(Rank { id: row.id.clone(), pinned: key.0, updated: key.1 });
            }
            if ask.before.as_ref().is_none_or(|before| compare_output_order(&key, before).is_gt()) {
                if artifacts.len() == limit { more = true; } else { artifacts.push(row); }
            }
            if previous.as_ref().is_some_and(|last| compare_output_order(last, &key).is_gt()) {
                // An older timestamp may have sorted differently as text.
                ordered = false;
            }
            previous = Some(key);
        })?;
        if stable && ordered && total > limit && bytes <= MAX_BYTES {
            store.outputs = Some(OutputIndex { selection, changes, keys, images });
        }
        Ok(OutputsPage { artifacts, more, total: Some(total), image_total: Some(images) })
    }
}

#[cfg(test)]
thread_local! {
    static OUTPUTS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts::outputs_page;

    #[tokio::test]
    async fn a_later_outputs_page_reads_only_its_rows_until_a_change() {
        let home = tempfile::tempdir().unwrap();
        let store = ArtifactStore::open(home.path().join("artifacts"), StoreOptions::default()).unwrap();
        for n in 0..11 {
            let path = home.path().join(format!("report-{n}.txt"));
            fs::write(&path, "output").unwrap();
            let mut made = Made::outside("write");
            made.where_.session = Some("ses_reports".into());
            store.change(&path.to_string_lossy(), made).await.unwrap();
        }
        let mut ask = OutputsAsk { sessions: Some(vec!["ses_reports".into()]), computer: "lab".into(), ..Default::default() };
        let mut seen = HashSet::new();
        for count in [5, 5, 1] {
            OUTPUTS_READ.set(0);
            let page = outputs_page(&store, &ask, 5).unwrap();
            assert_eq!(page.total, Some(11));
            assert_eq!(page.artifacts.len(), count);
            assert_eq!(page.more, count == 5);
            if ask.before.is_some() {
                assert!(OUTPUTS_READ.get() <= count, "read {} outputs for {count} rows", OUTPUTS_READ.get());
            }
            for row in &page.artifacts {
                assert!(seen.insert(row.id.clone()));
            }
            ask.before = Some(order_of(page.artifacts.last().unwrap(), "lab", None));
        }
        let last = ask.before.take().unwrap().2;
        let last = last.strip_prefix("lab:").unwrap();
        store.pin(last, Some((PinBy::You, None))).await.unwrap();
        let first = outputs_page(&store, &ask, 5).unwrap();
        assert_eq!(first.artifacts[0].id, last);
        ask.words = Some("report-10".into());
        assert_eq!(outputs_page(&store, &ask, 5).unwrap().total, Some(1));
    }
}
