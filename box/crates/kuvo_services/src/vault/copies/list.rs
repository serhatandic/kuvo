//! The setup's vault list on this computer, and how its computers share it. The signed setup document
//! says what the list comes to and carries the last small changes along, so those and their
//! signature can't come apart. The rows of a large one are mailed before it's signed. Whatever still
//! lacks rows asks for the groups that differ, the main first, and takes them only where the whole
//! then comes to what the main signed: who they came from doesn't matter.
//!
//! Until they're here the last whole list counts. Where nobody can give them, a login in a group
//! that changed asks first (`closed`), as the change may have taken a permission away.
use super::*;
use super::rows::{asks_first, is_pause, login};
use kuvo_peers::copies::{ASKING_AGAIN, PAGE_BYTES, Pages, page_ends};
use kuvo_store::row_groups::GROUPS;
use kuvo_store::vault_list::{self, At, Change, Head, Missing, Recent, Row, Settled, VaultList, carried, changed_groups};
use kuvo_wire::json::canonical;
use std::collections::{BTreeSet, HashSet};

/// The last changes the signed document carries along, at most.
const RECENT_BYTES: usize = 2_000;
/// How many groups a change there names; one that touched more names none, which means any.
const RECENT_GROUPS: usize = 64;
/// A larger change isn't mailed ahead: the others ask for it, in pages.
const AHEAD_BYTES: usize = 4 * 1024 * 1024;
/// More than the largest list comes to.
const MOST_PAGES: usize = 64;
/// The changes kept that came before their signature.
const AHEAD: usize = 8;
/// Of each group's digest, enough to find what differs. (What's then given is checked in full.)
const HINT: usize = 8;
/// How many changes later than the main's own list another computer's can be said to be.
const AHEAD_OF_MAIN: u64 = 1_000_000;
/// How long a computer that can be reached may leave an ask open before what changed is closed.
const UNANSWERED: Duration = Duration::from_secs(30);
/// A new main without the last rows goes back once they've been missing for this long, though a
/// computer that may have them is still away.
const GOES_BACK: Duration = Duration::from_secs(600);

/// The rows of a list that was in the setup document. Each is from before the list was beside it, so
/// what was said since is told from it, also where it's moved twice.
fn moved(old: &Catalogue, at: At) -> Result<Change> {
    let mut change = old.change(&old.touched(), At::default(), 0, |_| Ok(None))?;
    change.rows.push(VaultList::first_branch(at));
    Ok(change)
}

fn broken(error: vault_list::Error) -> Error {
    eprintln!("Vault: the list couldn't be read or written: {error}");
    Error::refused(503, BROKEN)
}

const BROKEN: &str = "Couldn't read or write the vault's list on this computer.";

pub(super) fn is_broken(error: &Error) -> bool {
    error.message == BROKEN
}

/// What the setup document says of the list.
#[derive(Clone)]
pub(super) struct Signed {
    pub head: Head,
    /// The computer that signed it, as the setup names it.
    pub by: String,
    recent: Vec<Recent>,
}

#[derive(Serialize, Deserialize)]
struct WireRecent {
    at: At,
    after: At,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rows: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gone: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    groups: Option<BTreeSet<u8>>,
}

fn rows_out(rows: &[Row]) -> Map<String, Value> {
    rows.iter().map(|row| (row.id.clone(), serde_json::from_str(&row.json).unwrap_or_default())).collect()
}

fn rows_in(rows: Map<String, Value>) -> Vec<Row> {
    rows.into_iter().map(|(id, value)| Row { id, json: canonical(&value) }).collect()
}

impl WireRecent {
    fn of(recent: &Recent) -> Self {
        let change = recent.change.as_ref();
        Self {
            at: recent.at,
            after: recent.after,
            rows: change.map(|change| rows_out(&change.rows)),
            gone: change.map(|change| change.gone.clone()).unwrap_or_default(),
            groups: recent.groups.clone(),
        }
    }

    fn read(self) -> Recent {
        let gone = self.gone;
        Recent { at: self.at, after: self.after, change: self.rows.map(|rows| Change { rows: rows_in(rows), gone }), groups: self.groups }
    }
}

impl Signed {
    /// None: not one this version reads.
    pub fn read(value: &Value) -> Option<Self> {
        Some(Self {
            head: vault_list::head_in(value)?,
            by: value["by"].as_str()?.into(),
            recent: Vec::<WireRecent>::deserialize(value.get("recent")?).ok()?.into_iter().map(WireRecent::read).collect(),
        })
    }

    fn value(&self) -> Value {
        let mut value = json!(self.head);
        value["by"] = json!(self.by);
        value["recent"] = json!(self.recent.iter().map(WireRecent::of).collect::<Vec<_>>());
        value
    }

    /// The next one, with this change as its last.
    fn next(before: Option<&Self>, head: Head, after: At, by: &str, change: &Change) -> Self {
        let size = |recent: &Recent| serde_json::to_vec(&WireRecent::of(recent)).map_or(usize::MAX, |bytes| bytes.len());
        let mut last = Recent { at: head.at, after, change: Some(change.clone()), groups: None };
        if size(&last) > RECENT_BYTES {
            let groups = change.groups();
            last.change = None;
            last.groups = (groups.len() <= RECENT_GROUPS).then_some(groups);
        }
        let mut recent: Vec<_> = before.map(|before| before.recent.clone()).unwrap_or_default();
        recent.push(last);
        while recent.len() > 1 && recent.iter().map(size).sum::<usize>() > RECENT_BYTES {
            recent.remove(0);
        }
        Self { head, by: by.into(), recent }
    }
}

/// The rows of some groups of the list `at`, a page of them.
#[derive(Serialize, Deserialize)]
pub(super) struct RowsPage {
    at: At,
    groups: BTreeSet<u8>,
    page: usize,
    of: usize,
    rows: Map<String, Value>,
}

/// What another computer lacks: what it has of each group (none: nothing of use), for the list `at`.
#[derive(Serialize, Deserialize)]
pub(super) struct Ask {
    at: At,
    digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    has: Option<String>,
}

/// A change to be signed: what the document will say, and the mail that goes ahead of it.
pub(super) struct Made {
    pub value: Value,
    pub ahead: Option<Value>,
}

/// Since when rows are missing, and who was asked.
struct Behind {
    at: At,
    /// Since when this very list is waited for.
    signed: Instant,
    since: Instant,
    asked: HashMap<ComputerKey, Instant>,
    // A limit is not evidence that the signed rows no longer exist.
    refused_any: bool,
    without: HashSet<ComputerKey>,
    /// What was given didn't come to it: all of it is asked for, not what differs.
    whole: bool,
    pages: HashMap<ComputerKey, (BTreeSet<u8>, Pages<Row>)>,
}

/// The logins that ask first for now: those of these groups (none said: all).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::vault) struct Closed(Option<BTreeSet<u8>>);

impl Closed {
    pub fn has(&self, id: &str) -> bool {
        self.0.as_ref().is_none_or(|groups| groups.contains(&vault_list::part_of(id)))
    }
}

/// Which other computers can be reached now.
pub(super) struct Around {
    /// The main, where that's another computer.
    pub main: Option<ComputerKey>,
    pub reachable: Vec<ComputerKey>,
    pub all: Vec<ComputerKey>,
}

pub(super) struct List {
    db: VaultList,
    signed: Option<Signed>,
    /// The list as the rest of the Vault reads it, and what it's made of.
    read: Option<((Head, Option<At>), Arc<Catalogue>)>,
    ahead: Vec<Recent>,
    behind: Option<Behind>,
    /// The setup document is from before the last list signed: its main lacked that one as it took over.
    older: bool,
    /// The list that was in the document was tried.
    tried: bool,
}

impl Behind {
    fn new(at: At, since: Instant) -> Self {
        Self { at, signed: Instant::now(), since, asked: HashMap::new(), refused_any: false, without: HashSet::new(), whole: false, pages: HashMap::new() }
    }
}

/// Whether one change came before another, by its number and when it was. A main that was put back to
/// an earlier day counts on from there in the same turn, so there the higher number may be the older.
fn earlier((at, time): (At, Option<u64>), (other, then): (At, Option<u64>)) -> bool {
    at < other && !(at.0 == other.0 && time.zip(then).is_some_and(|(time, then)| time > then))
}

impl List {
    pub fn open(home: &std::path::Path, setup: &str) -> Result<Self> {
        let (db, lost) = VaultList::open_mended(home, setup).map_err(broken)?;
        if lost {
            eprintln!("Vault: some of the list was lost on this computer's disk.");
        }
        Ok(Self { db, signed: None, read: None, ahead: Vec::new(), behind: None, older: false, tried: false })
    }

    /// The last whole list. None: this computer never had one. Where rows are missing, what the
    /// document says of a bot's or the whole Vault's pause counts already: no group closes for that.
    pub fn catalogue(&mut self) -> Result<Option<Arc<Catalogue>>> {
        let Some(head) = self.db.head().map_err(broken)? else { return Ok(None) };
        let of = (head, self.behind.as_ref().map(|behind| behind.at));
        if let Some((known, read)) = &self.read
            && *known == of
        {
            return Ok(Some(read.clone()));
        }
        let mut rows = self.db.rows().map_err(broken)?;
        if let (Some(signed), Some(_)) = (&self.signed, &self.behind) {
            for paused in signed.recent.iter().filter(|recent| recent.at > of.0.at).flat_map(|recent| &recent.change).flat_map(|change| &change.rows).filter(|row| is_pause(&row.id)) {
                rows.retain(|row| row.id != paused.id);
                rows.push(paused.clone());
            }
        }
        let read = Arc::new(Catalogue::of_rows(&rows));
        self.read = Some((of, read.clone()));
        Ok(Some(read))
    }

    pub fn follows(&self, signed: &Signed) -> bool {
        self.signed.as_ref().is_some_and(|now| now.head == signed.head)
    }

    pub fn signed_by(&self) -> Option<String> {
        self.signed.as_ref().map(|signed| signed.by.clone())
    }

    /// The number of the last whole list here.
    pub fn at(&self) -> Result<Option<At>> {
        Ok(self.db.head().map_err(broken)?.map(|head| head.at))
    }

    pub fn row(&self, id: &str) -> Result<Option<String>> {
        self.db.get(id).map_err(broken)
    }

    /// Whether the person removed this item before this: whoever changed it later hadn't heard.
    /// (`time` is when that was: see `earlier`.)
    pub fn removed_before(&self, id: &str, at: At, time: u64) -> Result<bool> {
        Ok(self.row(id)?.is_some_and(|json| vault_list::removal(&json).is_some()
            && earlier((vault_list::made(&json), vault_list::removal_time(&json)), (at, Some(time)))))
    }

    /// Whether the item itself last changed before this. (Every number of a later main is higher.)
    pub fn older_than(&self, id: &str, at: At, time: Option<u64>) -> Result<bool> {
        Ok(self.row(id)?.and_then(|json| login(&json)).is_none_or(|(item, _, now)| earlier((now, Some(item.changed)), (at, time))))
    }

    /// Whether the person removed this item, as the last whole list says.
    pub fn removed(&self, id: &str) -> Result<bool> {
        Ok(self.row(id)?.is_some_and(|json| vault_list::removal(&json).is_some()))
    }

    /// Whether the list here is the one the main signed last.
    #[cfg(test)]
    pub fn whole(&self) -> Result<bool> {
        Ok(match &self.signed {
            Some(signed) => self.db.head().map_err(broken)?.as_ref() == Some(&signed.head),
            None => false,
        })
    }

    /// Goes by what the setup document says now. Answers whether the list changed.
    pub fn follow(&mut self, signed: Signed) -> Result<bool> {
        let settled = self.db.settle(&signed.head).map_err(broken)?;
        self.older = settled == Settled::Older;
        match settled {
            Settled::Older => {
                // (After a start, all that's known of the last one is its head.)
                if self.signed.is_none()
                    && let Some(last) = self.db.signed().map_err(broken)?
                {
                    let whole = self.db.head().map_err(broken)?.as_ref() == Some(&last);
                    self.behind = (!whole).then(|| Behind::new(last.at, Instant::now()));
                    self.signed = Some(Signed { head: last, by: String::new(), recent: Vec::new() });
                }
                return Ok(false);
            }
            settled @ (Settled::Here | Settled::Took) => {
                self.signed = Some(signed);
                self.settled();
                return Ok(settled == Settled::Took);
            }
            Settled::Behind => {}
        }
        let at = signed.head.at;
        self.signed = Some(signed);
        if self.behind.as_ref().is_none_or(|behind| behind.at != at) {
            // (Who had nothing for the last one may have this one. How long rows have been missing
            // goes on: a main that signs on and on would never be found to be without them.)
            let since = self.behind.as_ref().map_or_else(Instant::now, |behind| behind.since);
            self.behind = Some(Behind::new(at, since));
        }
        self.join()
    }

    /// Whether this computer never had a list beside the document, and the document's wasn't tried yet.
    pub fn wants_the_documents(&self) -> bool {
        !self.tried && self.behind.is_some() && self.db.head().is_ok_and(|head| head.is_none())
    }

    /// COMPAT(0.8.0 betas): the first list beside the document is the one that was in it, which this
    /// computer has. Answers whether it's that.
    pub fn from_document(&mut self, old: &Catalogue) -> Result<bool> {
        let Some(signed) = self.signed.as_ref().filter(|_| self.behind.is_some()) else { return Ok(false) };
        if self.db.head().map_err(broken)?.is_some() {
            return Ok(false);
        }
        self.tried = true;
        let change = moved(old, signed.head.at)?;
        self.takes(&change)
    }

    fn settled(&mut self) {
        self.behind = None;
        let at = self.signed.as_ref().map_or(At::default(), |signed| signed.head.at);
        self.ahead.retain(|ahead| ahead.at > at);
    }

    /// Joins the changes that are here, up to what's signed.
    fn join(&mut self) -> Result<bool> {
        let (Some(signed), Some(_)) = (&self.signed, &self.behind) else { return Ok(false) };
        let here = self.db.head().map_err(broken)?.map_or(At::default(), |head| head.at);
        let mut all: Vec<Recent> = self.ahead.iter().filter(|ahead| !signed.recent.iter().any(|recent| recent.at == ahead.at && recent.change.is_some())).cloned().collect();
        all.extend(signed.recent.iter().filter(|recent| recent.change.is_some()).cloned());
        all.sort_by_key(|recent| recent.at);
        let Some(change) = carried(&all, here, signed.head.at) else { return Ok(false) };
        if self.takes(&change)? {
            return Ok(true);
        }
        self.ahead.clear();
        Ok(false)
    }

    /// Takes a change where it comes to what's signed.
    fn takes(&mut self, change: &Change) -> Result<bool> {
        let Some(signed) = self.signed.as_ref().map(|signed| signed.head.clone()) else { return Ok(false) };
        if self.db.stage(change, signed.at).map_err(broken)? != signed {
            self.db.unstage().map_err(broken)?;
            return Ok(false);
        }
        let took = self.db.settle(&signed).map_err(broken)? == Settled::Took;
        if took {
            self.settled();
        }
        Ok(took)
    }

    /// A change that came ahead of its signature, from the main. Answers whether the list changed.
    pub fn ahead(&mut self, change: Value) -> Result<bool> {
        let Ok(change) = serde_json::from_value::<WireRecent>(change) else { return Ok(false) };
        let change = change.read();
        let here = self.db.head().map_err(broken)?.map_or(At::default(), |head| head.at);
        if change.change.is_none() || change.at <= here || self.ahead.iter().any(|ahead| ahead.at == change.at) {
            return Ok(false);
        }
        self.ahead.push(change);
        if self.ahead.len() > AHEAD {
            self.ahead.remove(0);
        }
        self.join()
    }

    /// Whom to ask now for what's missing: the main while it can be reached, else each other one
    /// in turn. Nobody while a large change is still on its way.
    pub fn asks(&mut self, around: &Around, now: Instant) -> Result<Vec<(ComputerKey, Value)>> {
        let (Some(signed), Some(behind)) = (&self.signed, &mut self.behind) else { return Ok(Vec::new()) };
        let main = around.main.filter(|main| around.reachable.contains(main) && !behind.without.contains(main));
        if main.is_some() && signed.recent.last().is_some_and(|last| last.change.is_none()) && now.duration_since(behind.signed) < ASKING_AGAIN && now.duration_since(behind.since) < UNANSWERED {
            return Ok(Vec::new());
        }
        let waits = |key: &ComputerKey| behind.asked.get(key).is_some_and(|asked| now.duration_since(*asked) < ASKING_AGAIN);
        let next = match main {
            Some(main) => Some(main),
            None => {
                let mut left: Vec<_> = around.reachable.iter().filter(|key| !behind.without.contains(*key)).copied().collect();
                // (One that doesn't answer lets the next one have its turn.)
                left.sort_by_key(|key| (behind.asked.get(key).copied(), *key));
                if left.iter().any(waits) { None } else { left.first().copied() }
            }
        };
        let Some(next) = next.filter(|next| !waits(next)) else { return Ok(Vec::new()) };
        behind.asked.insert(next, now);
        behind.pages.remove(&next);
        let has = match behind.whole {
            true => None,
            false => Some(URL_SAFE_NO_PAD.encode(self.db.parts().map_err(broken)?.iter().flat_map(|digest| digest[..HINT].to_vec()).collect::<Vec<u8>>())),
        };
        Ok(vec![(next, json!({ "kind": "listAsk", "ask": Ask { at: signed.head.at, digest: signed.head.digest.clone(), has } }))])
    }

    /// What another computer asked for, in pages, where the list here is that very one.
    pub fn answers(&self, ask: &Ask) -> Result<Vec<Value>> {
        let without = || vec![json!({ "kind": "listWithout", "at": ask.at })];
        let Some(head) = self.db.head().map_err(broken)?.filter(|head| head.at == ask.at && head.digest == ask.digest) else {
            return Ok(without());
        };
        let has = ask.has.as_ref().and_then(|has| URL_SAFE_NO_PAD.decode(has).ok()).filter(|has| has.len() == GROUPS * HINT);
        let parts = self.db.parts().map_err(broken)?;
        let groups: BTreeSet<u8> = parts.iter().enumerate()
            .filter(|(n, digest)| has.as_ref().is_none_or(|has| has[n * HINT..(n + 1) * HINT] != digest[..HINT]))
            .map(|(n, _)| n as u8).collect();
        let rows = self.db.rows_in(&groups).map_err(broken)?;
        let ends = page_ends(rows.iter().map(|row| row.id.len() + row.json.len()), PAGE_BYTES);
        let (of, mut start) = (ends.len(), 0);
        Ok(ends.into_iter().enumerate().map(|(page, end)| {
            let rows = rows_out(&rows[start..end]);
            start = end;
            json!({ "kind": "listRows", "page": RowsPage { at: head.at, groups: groups.clone(), page, of, rows } })
        }).collect())
    }

    /// Rows another computer gave. Answers whether the list changed.
    pub fn given(&mut self, from: ComputerKey, page: RowsPage) -> Result<bool> {
        let Some(behind) = self.behind.as_mut().filter(|behind| behind.at == page.at && behind.asked.contains_key(&from)) else { return Ok(false) };
        // (More of it is coming: it isn't asked again meanwhile.)
        behind.asked.insert(from, Instant::now());
        let (groups, pages) = behind.pages.entry(from).or_default();
        if *groups != page.groups {
            (*groups, *pages) = (page.groups, Pages::default());
        }
        let result = if page.of > MOST_PAGES {
            Err(Error::refused(413, "This computer can’t take a Vault list over 64 pages. Shorten the list on the main computer to sync it again."))
        } else {
            pages.add((page.at.0, page.at.1), page.page, page.of, rows_in(page.rows))
                .map_err(|error| Error::refused(413, error.to_string()))
        };
        let rows = match result {
            Ok(Some(rows)) => rows,
            Ok(None) => return Ok(false),
            Err(error) => {
                behind.refused_any = true;
                behind.without.insert(from);
                behind.asked.remove(&from);
                behind.pages.remove(&from);
                return Err(error);
            }
        };
        let groups = std::mem::take(groups);
        behind.pages.remove(&from);
        if let Some(change) = self.db.change_to(&groups, rows).map_err(broken)?
            && self.takes(&change)?
        {
            return Ok(true);
        }
        // Not what the main signed. All of it once, in case what differs was found wrongly.
        if let Some(behind) = &mut self.behind {
            if behind.whole {
                behind.without.insert(from);
            }
            behind.whole = true;
            behind.asked.remove(&from);
        }
        Ok(false)
    }

    /// Another computer doesn't have what it was asked for.
    pub fn without(&mut self, from: ComputerKey, at: At) {
        if let Some(behind) = self.behind.as_mut().filter(|behind| behind.at == at) {
            behind.without.insert(from);
        }
    }

    pub fn missing_rows(&self) -> bool {
        self.behind.is_some()
    }

    /// What asks first for now: the main can't give what changed, nor has anyone else.
    pub fn closed(&self, around: &Around, now: Instant) -> Result<Option<Closed>> {
        let (Some(signed), Some(behind)) = (&self.signed, &self.behind) else { return Ok(None) };
        let main = around.main.is_some_and(|main| around.reachable.contains(&main) && !behind.without.contains(&main));
        if !behind.refused_any && (main || around.reachable.iter().any(|key| !behind.without.contains(key)) && now.duration_since(behind.since) < UNANSWERED) {
            return Ok(None);
        }
        let here = self.db.head().map_err(broken)?.map_or(At::default(), |head| head.at);
        Ok(Some(Closed(changed_groups(&signed.recent, here, signed.head.at))))
    }

    /// Whether this computer, now the main, goes on from the list it has: everyone but the computer
    /// that signed the last one has said they haven't its rows, or it's been long enough.
    pub fn goes_back(&self, around: &Around, now: Instant) -> bool {
        let (Some(signed), Some(behind)) = (&self.signed, &self.behind) else { return false };
        if behind.refused_any { return false; }
        if !self.db.head().is_ok_and(|head| head.is_some()) {
            // (It has nothing to go back to: not while any computer may still have the list.)
            return around.main.is_none() && around.all.iter().all(|key| behind.without.contains(key));
        }
        around.main.is_none()
            && (now.duration_since(behind.since) >= GOES_BACK
                || around.all.iter().all(|key| behind.without.contains(key) || encode(key) == signed.by && !around.reachable.contains(key)))
    }

    /// The main's change of these rows, staged. It counts once its document is signed (`follow`).
    pub fn change(&mut self, epoch: u64, by: &str, day: u64, next: &Catalogue, touched: &BTreeSet<String>) -> Result<Option<Made>> {
        let last = self.db.signed().map_err(broken)?;
        let here = self.db.head().map_err(broken)?;
        if last != here || self.signed.as_ref().map(|signed| &signed.head) != here.as_ref() {
            return Err(offline());
        }
        let at = here.as_ref().map_or(At::default(), |head| head.at).next(epoch);
        let change = next.change(touched, at, day, |id| self.db.get(id).map_err(broken))?;
        if change.is_empty() && here.is_some() {
            return Ok(None);
        }
        self.stage(at, by, day, change).map(Some)
    }

    /// The setup's first list, of one that was elsewhere: read back and compared before it's signed.
    pub fn first(&mut self, epoch: u64, by: &str, list: &Catalogue) -> Result<Made> {
        if self.db.signed().map_err(broken)?.is_some() || self.signed.is_some() {
            return Err(offline());
        }
        let at = At::default().next(epoch);
        let made = self.stage(at, by, 0, moved(list, at)?)?;
        let sorted = |list: &Catalogue| -> Result<String> {
            let mut value = serde_json::to_value(list).map_err(|_| invalid())?;
            for name in ["items", "grants"] {
                if let Some(all) = value.get_mut(name).and_then(Value::as_array_mut) {
                    all.sort_by_cached_key(canonical);
                }
            }
            Ok(canonical(&value))
        };
        if sorted(&Catalogue::of_rows(&self.db.staged_rows().map_err(broken)?))? != sorted(list)? {
            self.unmade()?;
            return Err(Error::refused(409, "The vault's list couldn't be moved as it is."));
        }
        Ok(made)
    }

    /// Whether the setup document is from before the last list here.
    pub fn older(&self) -> bool {
        self.older
    }

    /// The number of the last list signed that this computer knows of.
    pub fn last(&self) -> At {
        self.signed.as_ref().map_or(At::default(), |signed| signed.head.at)
    }

    /// The main signs the list it has again, with a number above every one from before it led, or
    /// from before it was put back to an earlier day (`asked`: the later one another computer has).
    /// None: it's signed so already, or lacks rows.
    pub fn sign_again(&mut self, epoch: u64, by: &str, day: u64, asked: Option<At>) -> Result<Option<Made>> {
        let (Some(signed), false) = (&self.signed, self.missing_rows()) else { return Ok(None) };
        let at = signed.head.at;
        let own = asked.filter(|asked| asked.0 == epoch && *asked > at && asked.1 - at.1.min(asked.1) <= AHEAD_OF_MAIN);
        if !(self.older || asked.is_some() && at.0 < epoch || own.is_some()) {
            return Ok(None);
        }
        self.stage(own.unwrap_or(at).next(epoch), by, day, Change::default()).map(Some)
    }

    /// The main was put back to an earlier day, and had signed `later` by then: it signs what it has as
    /// a branch, above both, and the others give it again what it said since. None: it lacks rows.
    pub fn sign_apart(&mut self, epoch: u64, by: &str, day: u64, later: At) -> Result<Option<Made>> {
        let (Some(signed), false) = (&self.signed, self.missing_rows()) else { return Ok(None) };
        let here = signed.head.at;
        // (Never the number that simply follows: that says nothing was lost.)
        let mut at = here.max(later).next(epoch);
        if at == here.next(epoch) {
            at = at.next(epoch);
        }
        self.stage(at, by, day, Change::default()).map(Some)
    }

    /// The main goes on from the list it has, though a later one was signed. What the document still
    /// says of that one is taken, and who may use a login that changed asks first from now on.
    pub fn go_back(&mut self, epoch: u64, by: &str, day: u64) -> Result<Made> {
        let signed = self.signed.clone().ok_or_else(offline)?;
        let here = self.db.head().map_err(broken)?.map_or(At::default(), |head| head.at);
        let closed = Closed(changed_groups(&signed.recent, here, signed.head.at));
        let mut rows: BTreeMap<String, String> = self.db.rows().map_err(broken)?.into_iter().filter(|row| closed.has(&row.id)).map(|row| (row.id, row.json)).collect();
        let before = rows.clone();
        for recent in signed.recent.iter().filter(|recent| recent.at > here) {
            for row in recent.change.iter().flat_map(|change| &change.rows) {
                rows.insert(row.id.clone(), row.json.clone());
            }
        }
        let changed = rows.into_iter().map(|(id, json)| Row { json: asks_first(&json).unwrap_or(json), id });
        let change = Change { rows: changed.filter(|row| before.get(&row.id) != Some(&row.json)).collect(), gone: Vec::new() };
        self.stage(signed.head.at.next(epoch), by, day, change)
    }

    fn stage(&mut self, at: At, by: &str, day: u64, mut change: Change) -> Result<Made> {
        let old = self.db.letting_go(day).map_err(broken)?;
        change.gone.extend(old.gone);
        change.rows.extend(old.rows);
        change.rows.extend(self.db.branch(at).map_err(broken)?);
        let after = self.db.head().map_err(broken)?.map_or(At::default(), |head| head.at);
        let head = self.db.stage(&change, at).map_err(broken)?;
        let signed = Signed::next(self.signed.as_ref(), head, after, by, &change);
        let large = signed.recent.last().is_none_or(|last| last.change.is_none());
        let bytes: usize = change.rows.iter().map(|row| row.id.len() + row.json.len()).sum();
        let ahead = (large && bytes <= AHEAD_BYTES).then(|| {
            json!({ "kind": "listAhead", "change": WireRecent::of(&Recent { at, after, change: Some(change), groups: None }) })
        });
        Ok(Made { value: signed.value(), ahead })
    }

    /// The change wasn't signed.
    pub fn unmade(&mut self) -> Result<()> {
        self.db.unstage().map_err(broken)
    }

    pub fn missing(&self) -> Result<Vec<Missing>> {
        self.db.missing().map_err(broken)
    }

    pub fn told(&mut self, ids: &[String]) -> Result<()> {
        self.db.told(ids).map_err(broken)
    }

    pub fn takes_add(&self, id: &str, at: At) -> Result<bool> {
        self.db.takes(id, at).map_err(broken)
    }
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;
