//! The recovery address belongs to this session, independent of Undo.
use super::*;

// A stop between the original and the last visitor cannot authorize
// publication at home. Carry just its recovery location through later hops.
#[derive(Serialize, Deserialize)]
struct Left {
    version: u8,
    visit: Option<String>,
    earlier: BTreeMap<String, String>,
    late: bool,
}

impl Left {
    fn read(at: &Path) -> io::Result<Self> {
        let left = files::read_json::<Self>(&at.join("commits-left"))?.unwrap_or_else(|| Self {
            version: 1,
            visit: None,
            earlier: BTreeMap::new(),
            late: false,
        });
        if left.version != 1 {
            return Err(damaged());
        }
        Ok(left)
    }
    fn save(&self, at: &Path) -> io::Result<()> {
        let file = at.join("commits-left");
        if self.visit.is_none() && self.earlier.is_empty() {
            if file.try_exists()? {
                files::remove_file_synced(&file)?;
            }
            return Ok(());
        }
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > 1024 {
            return Err(damaged());
        }
        files::write_atomic_confirmed(&file, &bytes)
    }
}

pub(in crate::work::placements::trip::transfer) fn record_offer(
    at: &Path,
    row: &Record,
    ask: &Value,
) -> io::Result<()> {
    let mut left = Left {
        version: 1,
        visit: None,
        earlier: BTreeMap::new(),
        late: false,
    };
    if let Some(earlier) = ask.get("earlierVisits") {
        left.earlier = serde_json::from_value(earlier.clone())?;
        for id in left.earlier.keys() {
            root(at, id)?;
        }
    }
    if let Some(visit) = ask["visit"].as_str() {
        root(at, visit)?;
        if row.home {
            left.visit = Some(visit.to_owned());
        } else {
            left.earlier.insert(visit.to_owned(), row.from.clone());
        }
    }
    left.save(at)
}

pub(super) fn clear(at: &Path, visit: &str) -> io::Result<()> {
    let mut left = Left::read(at)?;
    if left.visit.as_deref() == Some(visit) {
        left.visit = None;
        left.save(at)?;
    }
    Ok(())
}

pub(super) fn late(at: &Path, pending: bool) -> io::Result<()> {
    let mut left = Left::read(at)?;
    if left.visit.is_some() && left.late != pending {
        left.late = pending;
        left.save(at)?;
    }
    Ok(())
}

pub(super) fn line(at: &Path) -> io::Result<Option<String>> {
    let mut left = Left::read(at)?;
    if let Some(visit) = left.visit {
        left.earlier.insert(visit, record(at)?.from);
    }
    let mut locations = Vec::new();
    for (id, name) in left.earlier {
        root(at, &id)?;
        locations.push(format!("on {name}, in ~/.kuvo-code/run/trips/{id}/work"));
    }
    Ok(
        (!locations.is_empty())
            .then(|| format!("Some commits stayed {}.", locations.join(" and "))),
    )
}

pub(in crate::work::placements::trip::transfer) fn describe(
    ask: &mut Value,
    folder: &Path,
    returning: bool,
) -> io::Result<()> {
    let at = folder.parent().ok_or_else(damaged)?;
    let prior = Left::read(at)?;
    if !prior.earlier.is_empty() {
        ask["earlierVisits"] = json!(prior.earlier);
    }
    if commits::pending(folder, returning).unwrap_or(true) {
        ask["visit"] = at
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(damaged)?
            .into();
    }
    Ok(())
}

impl Placements {
    // If the original folder was unavailable at the switch, the visitor
    // didn't get an accepted comparison. Try Again can supply it later.
    pub(super) fn send_late_acceptance(&self, id: &str, row: &Record) -> io::Result<()> {
        let at = root(&self.home, id)?;
        if !row.home || row.source || !at.join("admitted").is_file() || !Left::read(&at)?.late {
            return Ok(());
        }
        let (base, kept) = original(&self.home, row.origin.as_ref().ok_or_else(damaged)?)?;
        let peer = decode_exact(&row.peer).ok_or_else(damaged)?;
        let link = link(self)?.clone();
        if !returned(&base, id).is_file()
            || !link.reachable(&peer)
            || !commits::capable(&link, &row.peer)
        {
            return Ok(());
        }
        let home = self.home.clone();
        let ask = json!({"tripAccepted":id});
        tokio::spawn(async move {
            if link
                .ask(peer, ask, Duration::from_secs(15))
                .await
                .is_ok_and(|r| r == true)
                && let Ok(_lock) = guard(&home, &kept)
            {
                let _ = late(&at, false);
            }
        });
        Ok(())
    }

    pub(in crate::work::placements::trip::transfer) fn late_acceptance(
        &self,
        peer: &str,
        id: &str,
    ) -> io::Result<Value> {
        let at = root(&self.home, id)?;
        let row = record(&at)?;
        let (visit, origin) = self.trip_at(&row.folder).ok_or_else(damaged)?;
        if !at.join("admitted").is_file()
            || origin.computer != peer
            || row.origin.as_ref() != Some(&origin)
        {
            return Err(damaged());
        }
        self.accept_return(peer, id, kuvo_store::locks::file_lock)?;
        let at = root(&self.home, &visit)?;
        if matches!(Point::at(&at, &origin)?, Point::Returned(back) if back == id) {
            let old = record(&at)?;
            self.schedule_return(visit, old, Finish::Moved);
        }
        Ok(json!(true))
    }
}
