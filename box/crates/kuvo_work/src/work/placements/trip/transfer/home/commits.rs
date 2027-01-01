//! The move receipt covers a checkout. A second receipt covers actual commits,
//! after landing, when we know which branch (if any) advanced. A lost reply
//! can be replayed against Git itself, even after the landing card has expired.
mod history;
use super::*;
use history::{Kind, inventory, missing, offer, publish};

type Tips = BTreeMap<String, Kind>;
// Leave space for the offer and project link envelope in one peer message.
const MAX_TIPS_BYTES: usize = 24 * 1024;
pub(in crate::work::placements::trip::transfer) fn capable(link: &Link, peer: &str) -> bool {
    link.reader()
        .view()
        .confirmed_announcement(peer)
        .is_some_and(|said| said.supports(crate::work::placements::TRIP_COMMITS))
}

// On an onward trip the arrival may already contain commits made at an
// earlier stop. Only the original comparison is known to be at home.
fn comparison(at: &Path, arrival: &Trees) -> io::Result<Trees> {
    let original = at.join("original.json");
    if original.try_exists()? {
        read::<Snapshot>(&original)?.git.ok_or_else(damaged)
    } else {
        Ok(arrival.clone())
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    version: u8,
    back: String,
    digest: String,
}

fn digest(visit: &str, back: &str, tips: &Tips) -> io::Result<String> {
    Ok(hex::encode(sha2::Sha256::digest(serde_json::to_vec(&(
        visit, back, tips,
    ))?)))
}

// 0.8.0 acknowledged files even when the only copy of an index version
// was in the expiring landing. Ask for proof of that version too.
fn separate_index(base: &Trees, accepted: &Trees) -> bool {
    accepted.index != accepted.work && accepted.index != base.index
}

fn unconfirmed(at: &Path, folder: &Path, base: &Trees) -> io::Result<Option<Tips>> {
    let base = comparison(at, base)?;
    let tips = inventory(folder, &base)?;
    if !at.join("visitor").try_exists()? {
        return Ok((!tips.is_empty()).then_some(tips));
    }
    let origin = record(at)?.origin.ok_or_else(damaged)?;
    let Point::Returned(back) = Point::at(at, &origin)? else {
        return Ok((!tips.is_empty()).then_some(tips));
    };
    if tips.is_empty()
        && !separate_index(
            &base,
            &read::<Snapshot>(&returned(at, &back))?
                .git
                .ok_or_else(damaged)?,
        )
    {
        return Ok(None);
    }
    let visit = at
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(damaged)?;
    if let Some(saved) = files::read_json::<Receipt>(&at.join("commits.json"))?
        && saved.version == 1
        && saved.back == back
        && saved.digest == digest(visit, &back, &tips)?
    {
        return Ok(None);
    }
    Ok(Some(tips))
}

pub(super) fn outstanding(at: &Path, folder: &Path, base: &Trees) -> io::Result<bool> {
    Ok(unconfirmed(at, folder, base)?.is_some())
}

// Only a refusal (including a history that can't be packed) starts a
// cooldown. A crash or lost reply must remain replayable immediately.
#[derive(Serialize, Deserialize)]
struct Attempt {
    version: u8,
    digest: String,
    delay: u64,
    after: u64,
}

fn attempt(at: &Path, digest: String, time: u64) -> io::Result<Option<Attempt>> {
    let path = at.join("commits-retry");
    let mut delay = 60;
    if let Some(old) = files::read_json::<Attempt>(&path)? {
        if old.version != 1 {
            return Err(damaged());
        }
        if old.digest == digest {
            if time < old.after {
                return Ok(None);
            }
            delay = old.delay.saturating_mul(2).min(86400);
        }
    }
    Ok(Some(Attempt {
        version: 1,
        digest,
        delay,
        after: time.saturating_add(delay),
    }))
}

#[derive(Serialize, Deserialize)]
struct Request {
    trip: String,
    proof: String,
    visit: String,
    back: String,
    tips: Tips,
    #[serde(skip_serializing_if = "Option::is_none")]
    pack: Option<pack::Built>,
}

pub(super) fn pending(folder: &Path, returning: bool) -> io::Result<bool> {
    let at = folder.parent().ok_or_else(damaged)?;
    let Some(base) = read::<Snapshot>(&at.join("base.json"))?.git else {
        return Ok(false);
    };
    let mut tips = inventory(folder, &comparison(at, &base)?)?;
    if !returning
        && let Some(head) =
            Git::at(folder).optional(&["rev-parse", "--verify", "--quiet", "HEAD"])?
    {
        tips.remove(&head);
    }
    Ok(!tips.is_empty())
}

// COMPAT(2027-04-01): a 0.8.0 visitor has no separate receipt and may retire
// an apparent fast-forward. Preserve a divergent incoming tip here too.
pub(super) fn keep_head(at: &Path, folder: &Path, cache: &Path) -> io::Result<()> {
    let Some(git) = read::<Snapshot>(&at.join("base.json"))?.git else {
        return Ok(());
    };
    if let Some(head) = git.head {
        let kind = if git.branch.is_some() {
            Kind::Branch
        } else {
            Kind::Detached
        };
        publish(folder, cache, &Tips::from([(head, kind)]), None)?;
    }
    Ok(())
}

impl Placements {
    pub(super) async fn return_commits(&self, at: &Path, row: &Record) -> io::Result<()> {
        let origin = row.origin.as_ref().ok_or_else(damaged)?;
        let Point::Returned(back) = Point::at(at, origin)? else {
            return Ok(());
        };
        let key = decode_exact(&origin.computer).ok_or_else(damaged)?;
        let link = link(self)?;
        if !link.reachable(&key) || !capable(link, &origin.computer) {
            return Ok(());
        }
        let (home, local, peer, stamp) = (
            self.home.clone(),
            at.to_owned(),
            origin.computer.clone(),
            row.identity.clone(),
        );
        let visit = at
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(damaged)?
            .to_owned();
        let (trip, proof) = (origin.trip.clone(), origin.proof.clone());
        let request = blocking(move || {
            let folder = local.join("work");
            if !same_folder(&folder, &stamp)? {
                return Err(damaged());
            }
            let Some(base) = read::<Snapshot>(&local.join("base.json"))?.git else {
                return Ok(None);
            };
            let Some(tips) = unconfirmed(&local, &folder, &base)? else {
                return Ok(None);
            };
            if serde_json::to_vec(&tips)?.len() > MAX_TIPS_BYTES {
                return Ok(None);
            }
            let Some(retry) = attempt(&local, digest(&visit, &back, &tips)?, now())? else {
                return Ok(None);
            };
            let pack = match offer(&home, &local, &back, &tips, &peer) {
                Ok(pack) => pack,
                Err(e) => {
                    write(&local.join("commits-retry"), &retry)?;
                    return Err(e);
                }
            };
            Ok(Some((
                Request {
                    trip,
                    proof,
                    visit,
                    back,
                    tips,
                    pack,
                },
                retry,
            )))
        })
        .await?;
        let Some((request, retry)) = request else {
            return Ok(());
        };
        let reply = link
            .ask(
                key,
                json!({"tripCommits":request}),
                Duration::from_secs(600),
            )
            .await;
        if matches!(reply, Err(Unanswered::Refused(_))) {
            write(&at.join("commits-retry"), &retry)?;
        }
        if reply.map_err(refused)?["confirmed"] != retry.digest {
            return Err(damaged());
        }
        files::write_atomic_confirmed(
            &at.join("commits.json"),
            &serde_json::to_vec(&Receipt {
                version: 1,
                back: request.back,
                digest: retry.digest,
            })?,
        )?;
        files::remove_file_synced(&at.join("commits-retry"))
    }

    pub(in crate::work::placements::trip::transfer) async fn receive_commits(
        &self,
        from: ComputerKey,
        value: &Value,
    ) -> io::Result<Value> {
        let request: Request = serde_json::from_value(value.clone())?;
        if request.tips.is_empty() && request.pack.is_some()
            || serde_json::to_vec(&request.tips)?.len() > MAX_TIPS_BYTES
        {
            return Err(damaged());
        }
        let base = root(&self.home, &request.trip)?;
        let at = root(&self.home, &request.back)?;
        root(&self.home, &request.visit)?;
        let kept = record(&base)?;
        let origin = kept.origin.as_ref().ok_or_else(damaged)?;
        if !kept.ready
            || !kept.source
            || kept.home
            || request.trip != origin.trip
            || request.proof != origin.proof
            || !returned(&base, &request.back).is_file()
            || base.join("closed").try_exists()?
        {
            return Err(damaged());
        }
        // A descendant can return directly. While the card exists, check
        // its peer too. After expiry only a direct visitor can recover.
        let card = at.with_extension("json").try_exists()?;
        if card {
            let row = record(&at)?;
            if row.source
                || !row.home
                || !row.ready
                || row.peer != encode(&from)
                || row.origin != kept.origin
                || !at.join("admitted").is_file()
            {
                return Err(damaged());
            }
        } else if kept.peer != encode(&from) || request.visit != request.trip {
            return Err(damaged());
        }
        if !same_folder(&kept.folder, &kept.identity)? || !kept.folder.join(".git").try_exists()? {
            return Err(changed_home());
        }
        let _folder = self
            .engine
            .get()
            .ok_or_else(unavailable)?
            .folders()
            .enter(&kept.folder)
            .await?;
        let mut pack = None;
        if let Some(built) = &request.pack {
            built.check()?;
            let (dir, tips) = (kept.folder.clone(), request.tips.clone());
            if blocking(move || Ok(!missing(&Git::at(&dir), &tips)?.is_empty())).await? {
                let _awake = kuvo_os::rental::enter().map_err(|_| unavailable())?;
                pack::check_room(&base, built.size * 3)?;
                let parts = self.home.join("run/trips/parts").join(&built.id);
                files::create_private_dirs(&parts)?;
                let path = parts.join(".pull");
                let lock = blocking(move || kuvo_store::locks::file_lock(&path)).await?;
                let path = self
                    .pull_into(link(self)?, from, &parts, built, |_, _| {})
                    .await
                    .map_err(|_| unavailable())?;
                pack = Some((path, lock));
            }
        }
        let home = self.home.clone();
        let digest = digest(&request.visit, &request.back, &request.tips)?;
        blocking(move || {
            let _guard = kuvo_store::locks::file_lock(&guard_path(&home, &kept)?)?;
            let _lock = kuvo_store::locks::file_lock(&base.join(".import"))?;
            start::check(&base, &kept)?;
            if base.join("closed").try_exists()? || !same_folder(&kept.folder, &kept.identity)? {
                return Err(changed_home());
            }
            if card {
                keep_staged(&home, &request.back, &at)?;
            } else {
                let before = read::<Snapshot>(&base.join("base.json"))?
                    .git
                    .ok_or_else(damaged)?;
                let after = read::<Snapshot>(&returned(&base, &request.back))?
                    .git
                    .ok_or_else(damaged)?;
                if separate_index(&before, &after) && !staged(&home, &request.back).is_dir() {
                    return Err(damaged());
                }
            }
            if !request.tips.is_empty() {
                publish(
                    &kept.folder,
                    &base.join("base"),
                    &request.tips,
                    pack.as_ref().map(|(p, _)| p.as_path()),
                )?;
            }
            if !same_folder(&kept.folder, &kept.identity)? {
                return Err(changed_home());
            }
            if card {
                notice::clear(&at, &request.visit)?;
            }
            Ok(())
        })
        .await?;
        self.told.send_modify(|n| *n = n.wrapping_add(1));
        Ok(json!({"confirmed":digest}))
    }
}

#[cfg(test)]
mod tests;
