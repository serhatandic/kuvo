//! Keeping the store within its budget: clearing, settling, compacting and loading its journal.
use super::*;

impl StoreInner {
    pub(super) fn set_budget(&mut self, bytes: u64, confirmed: bool) -> Result<Option<String>, StoreError> {
        let older = self.storage()?.older;
        if bytes < older && !confirmed { return Ok(Some(budget_confirmation(older).body)); }
        let mut settings = read_settings(&self.root)?;
        settings.insert("budget".to_owned(), Value::from(bytes));
        let encoded = serde_json::to_string(&ARTIFACT_SETTINGS_FORMAT.encode(settings)).map_err(io::Error::other)?;
        kuvo_store::files::write_atomic(&self.root.join("settings.json"), encoded.as_bytes())?;
        self.chosen_budget = Some(bytes);
        self.settle()?;
        Ok(None)
    }

    pub(super) fn clear_older(&mut self, before: Option<&str>) -> io::Result<usize> {
        let mut cleared = 0;
        for (id, n, _, _) in self.prunable()?.into_iter()
            .filter(|(_, _, at, _)| before.is_none_or(|b| at.as_str() < b))
        {
            if self.clear_version(&id, n, NoCopy::Cleared)? { cleared += 1; }
        }
        Ok(cleared)
    }

    pub(super) fn clear_version(&mut self, id: &str, n: u64, reason: NoCopy) -> io::Result<bool> {
        let Some(mut artifact) = self.artifacts.get_checked(id)? else { return Ok(false) };
        let Some(version) = artifact.versions.iter_mut().find(|v| v.n == n && v.kept) else { return Ok(false) };
        version.kept = false;
        version.reason = Some(reason);
        let snap = version.clone();
        self.write_entry(&artifact, Some(&snap))?;
        self.told(artifact);
        Ok(true)
    }

    pub(super) fn settle(&mut self) -> io::Result<()> {
        let budget = self.budget();
        if self.copy_bytes <= budget { return Ok(()) }
        let prunable = self.prunable()?;
        let mut older: u64 = prunable.iter().map(|(_, _, _, s)| *s).sum();
        for (id, n, _, size) in prunable {
            if older <= budget { break; }
            self.clear_version(&id, n, NoCopy::Cleared)?;
            older = older.saturating_sub(size);
        }
        Ok(())
    }

    /// Check occasionally during a long-running resident, not only on restart.
    /// Amortize the full checkpoint against obsolete journal entries.
    pub(super) fn check_compaction(&mut self, lines: usize) {
        const INTERVAL: usize = 8192;
        self.next_compaction = lines.saturating_add(INTERVAL);
        let Ok(live) = self.artifacts.live_lines() else { return };
        if lines > live.saturating_mul(2).saturating_add(INTERVAL)
            && self.artifacts.months_checked().is_ok_and(|months| self.compact(&months))
        {
            self.next_compaction = live.saturating_add(INTERVAL);
        }
    }

    pub(super) fn compact(&mut self, months: &[String]) -> bool {
        if !self.journal_consistent { return false; }
        let (file, tmp) = (self.root.join("log/0000-00.jsonl"), self.root.join("log/0000-00.jsonl.new"));
        let res = (|| -> io::Result<()> {
            let mut out = File::create(&tmp)?;
            let mut lines = 0usize;
            let mut after = String::new();
            loop {
                let batch = self.artifacts.page_checked(&after)?;
                let Some((last, _)) = batch.last() else { break };
                after = last.clone();
                for (_, body) in batch {
                    let artifact: Artifact = serde_json::from_str(&body).map_err(io::Error::other)?;
                    if artifact.versions.is_empty() {
                        writeln!(out, "{}", encode_journal_line(&artifact.header, None)?)?;
                        lines += 1;
                    } else {
                        for version in &artifact.versions {
                            writeln!(out, "{}", encode_journal_line(&artifact.header, Some(version))?)?;
                            lines += 1;
                        }
                    }
                }
            }
            out.sync_all()?;
            drop(out);
            kuvo_store::files::replace_synced(&tmp, &file)?;
            kuvo_store::files::sync_file_through(&file, &self.root)?;
            for month in months.iter().filter(|m| m.as_str() != "0000-00.jsonl") {
                // Remove oldest to newest. If removal fails, the surviving
                // suffix still replays to the current state.
                kuvo_store::files::remove_file_synced(&self.root.join("log").join(month))?;
            }
            kuvo_store::files::sync_parent(&file)?;
            self.artifacts.compacted(lines)
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
            self.journal_consistent = false;
        }
        res.is_ok()
    }

    pub(super) fn load(&mut self, shown: &[ShownCitation]) -> Result<(), StoreError> {
        let months = self.artifacts.months_checked()?;
        let root = self.root.clone();
        let lines = self.artifacts.load(|index| -> Result<usize, StoreError> {
            let mut total_lines = 0usize;
            for month in &months {
                let mut reader = BufReader::new(File::open(root.join("log").join(month))?);
                let mut raw = Vec::new();
                loop {
                    raw.clear();
                    if reader.read_until(b'\n', &mut raw)? == 0 { break; }
                    if raw.last() != Some(&b'\n') { break; }
                    if raw.iter().all(u8::is_ascii_whitespace) { continue; }
                    total_lines += 1;
                    let saved: Value = serde_json::from_slice(&raw).map_err(io::Error::other)?;
                    let decoded = ARTIFACT_INDEX_FORMAT.decode(saved)?;
                    let line: JournalLine = serde_json::from_value(Value::Object(decoded.fields)).map_err(io::Error::other)?;
                    if line.a.id.is_empty() {
                        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
                    }
                    index.put_entry(line.a, line.v)?;
                }
            }
            Ok(total_lines)
        })?;

        let pending_restore = self.root.join("restore-intent.json").try_exists()?;
        let mut marked = HashSet::new();
        for citation in shown.iter().filter(|_| !pending_restore) {
            let Some(mut artifact) = self.artifacts.get(&ArtifactStore::id_of(&citation.path)) else { continue };
            let when = Timestamp::from_millisecond(citation.at_ms).map(stamp).unwrap_or_else(|_| stamp(self.now()));
            if artifact.shown.as_deref().is_some_and(|e| e >= when.as_str()) { continue; }
            artifact.shown = Some(when);
            marked.insert(artifact.id.clone());
            self.artifacts.update::<(), io::Error>(|index| {
                index.invalidate()?;
                index.put(&artifact)
            })?;
        }

        let (mut dropped, mut any, mut after, mut versions_count, mut copy_uses) =
            (HashSet::new(), false, String::new(), 0usize, Vec::new());
        loop {
            let batch = self.artifacts.page_checked(&after)?;
            let Some((last_id, _)) = batch.last() else { break };
            after = last_id.clone();
            let root_ref = &self.root;
            self.artifacts.update::<(), io::Error>(|index| {
                for (id, body) in &batch {
                    let mut artifact = serde_json::from_str::<Artifact>(body).map_err(io::Error::other)?;
                    if !pending_restore && let Some(project) = artifact.where_.project.as_deref()
                        && artifact.where_.bots.is_empty() && artifact.pinned.is_none() && artifact.shown.is_none()
                        && in_scratch(&artifact.path, project)
                        && artifact.versions.iter().all(|v| !v.via.is_empty() && v.via.iter().all(|via| via == "shell"))
                    {
                        index.invalidate()?;
                        index.drop_id(id)?;
                        any = true;
                        for v in &artifact.versions {
                            if let Some(h) = v.hash.as_ref().filter(|h| h.starts_with("sha256:")) { dropped.insert(h.clone()); }
                        }
                        continue;
                    }
                    versions_count += artifact.versions.len() + 1;
                    let mime = type_of(&artifact.path, artifact.kind == Kind::File || artifact.mime == "application/octet-stream");
                    let mut modified = artifact.mime != mime;
                    artifact.mime = mime.to_owned();
                    for version in &mut artifact.versions {
                        if !version.kept { continue; }
                        let Some(hash) = &version.hash else { return Err(io::ErrorKind::InvalidData.into()) };
                        if !valid_copy_hash(hash) { return Err(io::ErrorKind::InvalidData.into()) }
                        let hex = hash.strip_prefix("sha256:").unwrap_or(hash);
                        if root_ref.join("copies").join(&hex[..hex.len().min(2)]).join(hex).try_exists()? {
                            copy_uses.push((hash.clone(), version.size));
                        } else {
                            version.kept = false;
                            modified = true;
                        }
                    }
                    if modified { index.invalidate()?; index.put(&artifact)?; }
                }
                Ok(())
            })?;
        }
        for (hash, size) in copy_uses { self.use_copy(&hash, size, 1); }
        self.next_compaction = lines.saturating_add(8192);
        if !pending_restore && (any || (lines > 1000 && lines > versions_count * 2)) {
            if !self.compact(&months) { return Err(io::Error::other("Artifact checkpoint did not commit").into()); }
            self.next_compaction = versions_count.saturating_add(8192);
        } else {
            for id in marked {
                if let Some(artifact) = self.artifacts.get_checked(&id)? { self.write_entry(&artifact, None)?; }
            }
        }
        for hash in dropped {
            if !self.copies.contains_key(&hash) && !self.root.join("restore-intent.json").try_exists()? { let _ = kuvo_store::files::remove_file_synced(&self.copy_path(&hash)); }
        }
        Ok(())
    }
}

/// Marks that the record has been tidied of what commands made beyond the rule for files no
/// tool call named (`folders.rs`), so it's done once, on the update that brought the rule.
const TIDIED: &str = "tidied-v1.json";
/// First versions of one burst from outside a turn are each this close to the one before.
const BURST_GAP_MS: i64 = 2000;
/// How many artifacts are dropped under one hold of the store.
const DROP_CHUNK: usize = 256;

pub(super) fn tidied(root: &Path) -> bool { root.join(TIDIED).exists() }

/// Whether every version of an artifact was made by commands, and nothing made it worth
/// keeping: never pinned or shown, and not a bot's memory or skill.
fn made_by_commands_only(artifact: &Artifact) -> bool {
    artifact.pinned.is_none() && artifact.shown.is_none() && !kinds_kept_whole(artifact.kind)
        && !artifact.versions.is_empty()
        && artifact.versions.iter().all(|v| !v.via.is_empty() && v.via.iter().all(|via| via == "shell" || via == "outside"))
}

/// What groups command-made files into one go: their turn, or outside a turn their bot.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Maker { Turn(String, Option<String>), Outside(String) }

struct CommandMade {
    id: String,
    useful: bool,
    made: Maker,
    at: i64,
}

impl CommandMade {
    fn of(artifact: Artifact) -> Option<Self> {
        if !made_by_commands_only(&artifact) { return None; }
        let first = artifact.versions.first()?;
        let made = match &first.turn {
            Some(turn) => Maker::Turn(turn.session.clone(), turn.message.clone()),
            None => Maker::Outside(artifact.where_.bots.first().cloned().unwrap_or_default()),
        };
        Some(Self {
            useful: crate::artifacts::policy::useful_file(&artifact.path),
            at: parse_millis(&first.at).unwrap_or(0),
            made,
            id: artifact.header.id,
        })
    }
}

/// Which of the artifacts commands made the rule wouldn't have kept: files that aren't useful,
/// and bulk: more than `BULK` useful ones made at once, in a turn or by a bot outside one, where
/// "at once" is a run whose first versions are each within `BURST_GAP_MS` of the one before (a
/// bot writing a page now and then over hours made each on its own).
fn unwanted(made: &mut [CommandMade]) -> HashSet<String> {
    use crate::artifacts::turnfiles::BULK;
    let mut out: HashSet<String> = made.iter().filter(|each| !each.useful).map(|each| each.id.clone()).collect();
    made.sort_unstable_by(|a, b| a.made.cmp(&b.made).then(a.at.cmp(&b.at)));
    for together in made.chunk_by(|a, b| a.made == b.made && b.at - a.at <= BURST_GAP_MS) {
        if together.iter().filter(|each| each.useful).count() > BULK {
            out.extend(together.iter().map(|each| each.id.clone()));
        }
    }
    out
}

/// Once, after the store opens: remove what commands made that the rule for files no tool call
/// named wouldn't have kept, from the index, the journal (by compacting it) and the kept copies.
/// It looks without holding the store's writes back, then drops a chunk at a time and compacts,
/// each under the write lock, so recordings wait for one step at most. Any failure leaves it to
/// run again at the next open.
pub(super) fn tidy(shared: &Mutex<StoreInner>, write_lock: &tokio::sync::Mutex<()>) {
    let mut made = Vec::new();
    let mut after = String::new();
    loop {
        let Ok(batch) = shared.lock().unwrap().artifacts.page_checked(&after) else { return };
        let Some((last, _)) = batch.last() else { break };
        after = last.clone();
        made.extend(batch.into_iter()
            .filter_map(|(_, body)| serde_json::from_str::<Artifact>(&body).ok())
            .filter_map(CommandMade::of));
    }
    let unwanted: Vec<String> = unwanted(&mut made).into_iter().collect();
    drop(made);
    let mut removed = 0;
    for chunk in unwanted.chunks(DROP_CHUNK) {
        let _writes = write_lock.blocking_lock();
        match shared.lock().unwrap().drop_made(chunk) {
            Ok(n) => removed += n,
            Err(_) => return,
        }
    }
    let _writes = write_lock.blocking_lock();
    let inner = shared.lock().unwrap();
    let _ = kuvo_store::files::write_atomic(&inner.root.join(TIDIED), format!("{{\"removed\":{removed}}}\n").as_bytes());
}

impl StoreInner {
    /// Drop artifacts that are still only commands' (checked again: the store went on meanwhile)
    /// and let go of their kept copies.
    fn drop_made(&mut self, ids: &[String]) -> io::Result<usize> {
        if !self.journal_consistent || self.root.join("restore-intent.json").try_exists()? {
            return Err(io::Error::other("An artifact change is still being kept"));
        }
        let dropping: Vec<Artifact> = ids.iter()
            .filter_map(|id| self.artifacts.get(id))
            .filter(made_by_commands_only)
            .collect();
        let months = self.artifacts.months_checked()?;
        self.artifacts.update::<(), io::Error>(|index| {
            if !dropping.is_empty() { index.invalidate()?; }
            for artifact in &dropping { index.drop_artifact(artifact)?; }
            Ok(())
        })?;
        if !dropping.is_empty() {
            if !self.compact(&months) {
                return Err(io::Error::other("Artifact checkpoint did not commit"));
            }
        }
        for artifact in &dropping {
            for version in artifact.versions.iter().filter(|v| v.kept) {
                if let Some(hash) = &version.hash { self.use_copy(hash, version.size, -1); }
            }
            self.files.remove(&artifact.id);
            self.recorded.remove(&artifact.path);
        }
        Ok(dropping.len())
    }
}
