//! Reading the store: versions, lists, timelines and what it holds.
use super::*;

impl StoreInner {
    pub(super) fn bytes(&self, id: &str, n: u64) -> Option<Option<Vec<u8>>> {
        let version = self.artifacts.get(id)?.versions.into_iter().find(|v| v.n == n)?;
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
        })
    }

    pub(super) fn session_outputs(&self, sessions: Option<&[String]>) -> Vec<Summary> {
        let scopes: Vec<Scope> = match sessions {
            Some(list) => list.iter().map(|s| Scope { session: Some(s.clone()), ..Default::default() }).collect(),
            None => vec![Scope::default()],
        };
        let (mut seen, mut found) = (HashSet::new(), Vec::new());
        for scope in scopes {
            self.artifacts.read_values(&scope, false, |rows| {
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
        self.artifacts.read_values(scope, false, |rows| {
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

    pub(super) fn prunable(&self) -> io::Result<Vec<(String, u64, String, u64)>> {
        let mut found = Vec::new();
        let mut after = String::new();
        loop {
            let batch = self.artifacts.page_checked(&after)?;
            let Some((last, _)) = batch.last() else { break };
            after = last.clone();
            for (_, body) in batch {
                let artifact: Artifact = serde_json::from_str(&body).map_err(io::Error::other)?;
                if artifact.pinned.is_some() || kinds_kept_whole(artifact.kind) { continue; }
                let deleted = artifact.versions.last().is_some_and(|v| v.status == VersionStatus::Deleted);
                let newest_n = (!deleted).then(|| artifact.versions.iter().rev().find(|v| v.kept).map(|v| v.n)).flatten();
                for version in &artifact.versions {
                    if version.kept && Some(version.n) != newest_n {
                        found.push((artifact.id.clone(), version.n, version.at.clone(), version.size));
                    }
                }
            }
        }
        found.sort_by(|a, b| a.2.cmp(&b.2));
        Ok(found)
    }

    pub(super) fn storage(&self) -> io::Result<StorageInfo> {
        let older = self.prunable()?.iter().map(|(_, _, _, s)| *s).sum();
        let (free, floor) = self.policy.space();
        Ok(StorageInfo { copies: self.copy_bytes, older, budget: self.budget(), free, floor, low: free < floor })
    }
}

impl StoreInner {
    /// One record of each file in the order a page lists them, including records
    /// of a file reached through more than one path.
    pub(super) fn ordered_outputs(&self, sessions: Option<&[String]>, words: &[String], kind: Option<Kind>, mut take: impl FnMut(Summary)) -> io::Result<()> {
        // Pictures found and not recorded yet take the places they'll have once they are.
        let mut waiting = self.waiting_outputs(sessions, kind)?;
        let by_kind = kind.is_some();
        waiting.sort_by(|a, b| place(a, by_kind).cmp(&place(b, by_kind)));
        let unrecorded: HashSet<String> = waiting.iter().map(|summary| summary.header.id.clone()).collect();
        let mut files = HashSet::new();
        let mut list = |summary: Summary| -> io::Result<()> {
            let header = &summary.header;
            // The conversation owns the actual attachment. When retention removes it,
            // an unpinned reference with no saved copy is no longer a listed picture.
            if !summary.latest.kept && summary.latest.via.iter().any(|via| via == "attachment") {
                match fs::symlink_metadata(&header.path) {
                    Ok(meta) if meta.is_file() => {},
                    Ok(_) => return Ok(()),
                    Err(error) if is_not_found(&error) => return Ok(()),
                    Err(error) => return Err(error),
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
            if unrecorded.contains(&summary.header.id) { return Ok(()); }
            while waiting.last().is_some_and(|next| place(next, by_kind) > place(&summary, by_kind)) {
                if let Some(next) = waiting.pop() { list(next)?; }
            }
            list(summary)
        })?;
        while let Some(next) = waiting.pop() { list(next)?; }
        Ok(())
    }
}

/// Where an output stands in a page, as the index orders them: the greatest first.
fn place(summary: &Summary, by_kind: bool) -> (bool, &str, &str) {
    (!by_kind && summary.header.pinned.is_some(), summary.header.updated.as_str(), summary.header.id.as_str())
}

impl ArtifactStore {
    /// Stream summaries in a page's order, from its beginning, so the count
    /// and every page use the same file identities.
    pub(crate) fn ordered_outputs(&self, sessions: Option<&[String]>, words: &[String], kind: Option<Kind>, take: impl FnMut(Summary)) -> io::Result<()> {
        self.ensure_history().map_err(io::Error::other)?;
        if let Some(inner) = self.deferred.inner.get() {
            inner.lock().unwrap().ordered_outputs(sessions, words, kind, take)?;
        }
        Ok(())
    }
}
