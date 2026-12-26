//! The main computer's numbers: it spends blocks of its ledger, within the relay lease's reserve,
//! and grants an import's claims to its own numbers. (Only the main numbers items, #5340: it no
//! longer lends blocks to the others.)

mod claims;

pub(super) use claims::{Grant, contains, runs};

use super::store::{self, Error, Store};
use kuvo_peers::setup_lists::Reader;
use kuvo_setup::{QueueNumberLease, QueueSetup, SetupHandle};
use kuvo_store::{format::Fields, work_queue::state};
use serde_json::{Value, json};
use std::{collections::HashSet, io, sync::Arc};

const MAX: u64 = 999_999;
const BLOCK: u64 = 50;
const LOW: u64 = 15;
const MOST_RANGES: usize = 400;

/// The numbers the list's items have. A main can hold some of them in reserve still: it was put back to
/// an earlier day, or began with an empty list, and got the items given numbers since from another
/// computer's copy. Those aren't given out again.
pub(super) struct Held(HashSet<u64>);

impl Held {
    pub fn by(items: &[Arc<store::Item>]) -> Self {
        Self(items.iter().filter_map(|item| item.number).map(|number| number as u64).collect())
    }

    fn highest(&self) -> u64 {
        self.0.iter().copied().max().unwrap_or(0)
    }
}

#[derive(Clone)]
pub(super) struct Numbers {
    store: Store,
    /// A change of the ledger can wait for the setup to answer.
    turn: Arc<tokio::sync::Mutex<()>>,
    setup: SetupHandle,
    peers: Reader,
}

impl Numbers {
    pub fn new(store: &Store, setup: SetupHandle, peers: Reader) -> Self {
        Self {
            store: store.clone(),
            turn: Default::default(),
            setup,
            peers,
        }
    }

    pub async fn allocate(&self, count: usize, held: Held, now: i64) -> Result<Vec<u64>, Error> {
        let mut turn = self.turn().await?;
        tokio::task::spawn_blocking(move || turn.allocate(count, &held, now)).await.map_err(io::Error::other)?
    }

    pub async fn answer_own(&self, held: Held, now: i64) -> Result<Option<Grant>, Error> {
        let Some(setup) = self.setup.queue_setup().filter(|setup| setup.main_here) else {
            return Ok(None);
        };
        // A quiet main has no number request to answer. In particular, don't ask
        // setup for a new reservation simply because the exchange task woke up.
        let asking = self.ledger(|ledger| ledger.get("asking").is_some_and(valid_ask)).await?;
        if !asking {
            return Ok(None);
        }
        let mut turn = self.turn().await?;
        tokio::task::spawn_blocking(move || turn.change(&held, |ledger, scope| {
            let Some(mut ask) = ledger
                .fields
                .get("asking")
                .filter(|ask| valid_ask(ask))
                .cloned()
            else {
                return Ok(None);
            };
            ask["own"] = true.into();
            let reply = ledger.give(scope, &setup.primary, &ask, now)?;
            Ok(reply.as_ref().and_then(|block| ledger.receive_block(block)))
        }))
        .await
        .map_err(io::Error::other)?
    }

    async fn ledger<T: Send + 'static>(&self, read: impl FnOnce(&Fields) -> T + Send + 'static) -> Result<T, Error> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || Ok(read(&store.fields(state::NUMBERS)?))).await.map_err(io::Error::other)?
    }

    /// The ledger, for one that changes it: all it has to wait for is done with. Taken before the
    /// queue's turn, never within it.
    pub async fn turn(&self) -> Result<Turn, Error> {
        let turn = self.turn.clone().lock_owned().await;
        let setup = self.setup.queue_setup();
        let lease = if setup.as_ref().is_some_and(|setup| setup.main_here) {
            self.setup
                .queue_number_lease()
                .await
                .map_err(io::Error::other)?
        } else {
            None
        };
        let independent = setup.is_none() && self.peers.view().roster.members.is_empty();
        Ok(Turn {
            _turn: turn,
            store: self.store.clone(),
            now: self.setup.clone(),
            scope: Scope { setup, lease, independent },
        })
    }
}

/// The ledger's turn, and what it may give out by. Its work is for a thread that can wait.
pub(super) struct Turn {
    _turn: tokio::sync::OwnedMutexGuard<()>,
    store: Store,
    now: SetupHandle,
    scope: Scope,
}

impl Turn {
    pub fn allocate(&mut self, count: usize, held: &Held, now: i64) -> Result<Vec<u64>, Error> {
        self.allocate_with_used(count, Vec::new(), held, now)
    }

    /// Records existing claims and assigns the remaining items in one ledger write.
    pub fn allocate_with_used(
        &mut self,
        count: usize,
        used: Vec<u64>,
        held: &Held,
        now: i64,
    ) -> Result<Vec<u64>, Error> {
        if count == 0 && used.is_empty() {
            return Ok(Vec::new());
        }
        self.change(held, |ledger, scope| {
            let allocated = if count == 0 {
                Vec::new()
            } else {
                ledger.allocate(scope, count, held, now)?
            };
            ledger.note_used(used);
            Ok(allocated)
        })
    }

    fn change<T>(
        &mut self,
        held: &Held,
        change: impl FnOnce(&mut Ledger, &Scope) -> io::Result<T>,
    ) -> Result<T, Error> {
        // (The queue's turn can come a while after this one: numbers are only given out by the
        // setup they were reserved in.)
        let standing = |setup: Option<&QueueSetup>| setup.map(|setup| (setup.id.clone(), setup.epoch, setup.main_here, setup.merging));
        if standing(self.now.queue_setup().as_ref()) != standing(self.scope.setup.as_ref()) {
            return Err(Error::Busy);
        }
        let fields = self.store.fields(state::NUMBERS)?;
        let mut ledger = Ledger::read(fields.clone(), held.highest());
        let result = change(&mut ledger, &self.scope)?;
        if ledger.fields != fields {
            self.store.put_state(state::NUMBERS, &ledger.fields)?;
        }
        Ok(result)
    }
}

struct Scope {
    setup: Option<QueueSetup>,
    lease: Option<QueueNumberLease>,
    independent: bool,
}

impl Scope {
    fn main(&self) -> bool {
        self.independent || self.setup.as_ref().is_some_and(|setup| setup.main_here)
    }
}

struct Ledger {
    fields: Fields,
    fallback_next: u64,
    leases: Vec<[u64; 2]>,
    used: Vec<[u64; 2]>,
}

impl Ledger {
    fn read(fields: Fields, local_max: u64) -> Self {
        let leases = ranges(fields.get("leases"));
        let used = ranges(fields.get("used"));
        Self {
            fields,
            fallback_next: local_max.saturating_add(1),
            leases,
            used,
        }
    }

    fn allocate(&mut self, scope: &Scope, count: usize, held: &Held, now: i64) -> io::Result<Vec<u64>> {
        let setup = scope.setup.as_ref();
        if setup.is_some_and(|setup| setup.merging) {
            return Ok(Vec::new());
        }
        let main = scope.main();
        let primary = if main {
            Some("self")
        } else {
            setup.map(|setup| setup.primary.as_str())
        };
        if let Some(primary) = primary {
            let previous = self.fields.get("primary").and_then(Value::as_str);
            if previous != Some(primary) {
                if previous == Some("self") {
                    self.ask(now)?;
                }
                self.fields.insert("primary".into(), primary.into());
            }
            self.fields.remove("through");
        }
        let before = self.leases.clone();
        let mut allocated = Vec::new();
        let mut used = Vec::new();
        while allocated.len() < count {
            if self.leases.is_empty() && main {
                let ceiling = self.ceiling(setup, scope.lease.as_ref());
                if let Some(ceiling) = ceiling {
                    let from = self.next();
                    let to = from.saturating_add(BLOCK - 1).min(ceiling);
                    if from <= to {
                        self.fields.insert("next".into(), (to + 1).into());
                        self.leases.push([from, to]);
                    }
                }
            }
            let Some(range) = self.leases.first_mut() else {
                break;
            };
            let number = range[0];
            if number == range[1] {
                self.leases.remove(0);
            } else {
                range[0] += 1;
            }
            used.push(number);
            if !held.0.contains(&number) {
                allocated.push(number);
            }
        }
        if self.leases != before {
            self.fields.insert("leases".into(), json!(self.leases));
        }
        self.note_used(used);
        let left: u64 = self.leases.iter().map(|[from, to]| to - from + 1).sum();
        if allocated.len() != count || (!main && left <= LOW) {
            self.ask(now)?;
        }
        Ok(allocated)
    }

    fn give(
        &mut self,
        scope: &Scope,
        by: &str,
        ask: &Value,
        now: i64,
    ) -> io::Result<Option<Value>> {
        let Some(setup) = scope
            .setup
            .as_ref()
            .filter(|setup| setup.main_here && !setup.merging)
        else {
            return Ok(None);
        };
        let Some(ceiling) = self.ceiling(Some(setup), scope.lease.as_ref()) else {
            return Ok(None);
        };
        let Some(id) = ask["id"].as_str().filter(|id| {
            id.strip_prefix("wqn_").is_some_and(|nonce| {
                (8..=40).contains(&nonce.len())
                    && nonce
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
            })
        }) else {
            return Ok(None);
        };
        if let Some(saved) = self.fields.get("given").and_then(|given| given.get(id)) {
            if saved
                .get("by")
                .is_some_and(|owner| owner.as_str() != Some(by))
            {
                return Ok(None);
            }
            return Ok(Some(
                json!({"id":id, "from":saved["from"], "to":saved["to"],
                "granted":saved.get("granted").cloned().unwrap_or_else(|| json!([]))}),
            ));
        }
        let count = integer(&ask["count"]).map_or(BLOCK, |count| count.clamp(1, 200));
        let top = integer(&ask["top"])
            .filter(|top| (1..=MAX).contains(top))
            .map_or(0, |top| top.min(MAX - 4 * BLOCK));
        let next = self.next().max(top + 1);
        self.fields.insert("next".into(), next.into());
        let claims = ranges(ask.get("claims"));
        if !self.claim_room(&claims, count, ceiling) {
            return Ok(None);
        }
        let offered = self.grant_claims(by, &claims, ceiling - count);
        let from = self.next();
        let to = from + count - 1;
        self.fields.insert("next".into(), (to + 1).into());
        let mut given = self
            .fields
            .get("given")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        given.insert(
            id.into(),
            json!({"from":from,"to":to,"granted":offered,"at":now,"by":by}),
        );
        let mut ordered: Vec<_> = given.into_iter().collect();
        ordered.sort_by_key(|(_, block)| block["at"].as_i64().unwrap_or_default());
        ordered.drain(..ordered.len().saturating_sub(500));
        self.fields
            .insert("given".into(), Value::Object(ordered.into_iter().collect()));
        Ok(Some(json!({"id":id,"from":from,"to":to,"granted":offered})))
    }

    fn receive_block(&mut self, block: &Value) -> Option<Grant> {
        let id = block["id"].as_str()?;
        let from = integer(&block["from"])?;
        let to = integer(&block["to"])?;
        let asked = self.fields.get("asking")?;
        if from == 0 || to < from || to > MAX || to - from > 1000 || asked["id"] != id {
            return None;
        }
        let answer = claims::grant(asked, block);
        self.fields.remove("asking");
        self.leases.push([from, to]);
        self.leases = joined(std::mem::take(&mut self.leases));
        self.fields.insert("leases".into(), json!(self.leases));
        Some(answer)
    }

    fn next(&self) -> u64 {
        self.fields
            .get("next")
            .and_then(integer)
            .filter(|n| *n > 0)
            .unwrap_or(self.fallback_next)
    }

    fn ceiling(
        &mut self,
        setup: Option<&QueueSetup>,
        lease: Option<&QueueNumberLease>,
    ) -> Option<u64> {
        let Some(setup) = setup else { return Some(MAX) };
        let lease = lease?;
        if let Some(allocation) = &setup.allocation {
            let stamp = format!("{}:{}", setup.id, setup.epoch);
            if self.fields.get("leadership").and_then(Value::as_str) != Some(&stamp)
                || self.fields.get("allocation").and_then(integer) != Some(allocation.sequence)
            {
                let high = self
                    .leases
                    .iter()
                    .chain(&self.used)
                    .map(|range| range[1])
                    .max()
                    .unwrap_or(0);
                let next = self
                    .next()
                    .max(self.fallback_next)
                    .max(high + 1)
                    .max(allocation.fields.get("next").and_then(integer).unwrap_or(1));
                self.fields.insert("next".into(), next.into());
                for field in ["given", "granted"] {
                    if let Some(value) = allocation
                        .fields
                        .get(field)
                        .filter(|value| value.is_object())
                    {
                        self.fields.insert(field.into(), value.clone());
                    } else {
                        self.fields.remove(field);
                    }
                }
                if let Some(granted) = self
                    .fields
                    .get_mut("granted")
                    .and_then(Value::as_object_mut)
                    && let Some(own) = granted.remove(&setup.primary)
                {
                    granted.insert("self".into(), own);
                }
                self.fields.insert("leadership".into(), stamp.into());
                self.fields
                    .insert("allocation".into(), allocation.sequence.into());
            }
        }
        self.fields.insert(
            "next".into(),
            self.next().max(lease.floor.saturating_add(1)).into(),
        );
        Some(MAX.min(lease.high))
    }

    fn ask(&mut self, now: i64) -> io::Result<()> {
        let valid = self.fields.get("asking").is_some_and(valid_ask);
        if !valid {
            let id = ask_id()?;
            self.fields
                .insert("asking".into(), json!({"id":id,"count":BLOCK,"since":now}));
        }
        Ok(())
    }
}

fn ask_id() -> io::Result<String> {
    let mut bytes = [0; 12];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(format!("wqn_{}", kuvo_wire::keys::encode(&bytes)))
}

fn integer(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&number))
        .then_some(number as u64)
}

fn ranges(value: Option<&Value>) -> Vec<[u64; 2]> {
    store::array(value)
        .iter()
        .filter_map(|value| {
            let range = value.as_array()?;
            let [from, to] = range.as_slice() else {
                return None;
            };
            let (from, to) = (integer(from)?, integer(to)?);
            (from > 0 && from <= to && to <= MAX).then_some([from, to])
        })
        .rev()
        .take(MOST_RANGES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn joined(mut given: Vec<[u64; 2]>) -> Vec<[u64; 2]> {
    given.sort_by_key(|range| range[0]);
    let mut joined: Vec<[u64; 2]> = Vec::new();
    for [from, to] in given {
        if let Some(last) = joined.last_mut()
            && from <= last[1] + 1
        {
            last[1] = last[1].max(to);
        } else {
            joined.push([from, to]);
        }
    }
    joined.drain(..joined.len().saturating_sub(MOST_RANGES));
    joined
}

fn valid_ask(ask: &Value) -> bool {
    ask["id"].is_string() && ask["count"].is_number() && ask["since"].is_number()
}

fn intersect(left: &[[u64; 2]], right: &[[u64; 2]]) -> Vec<[u64; 2]> {
    joined(
        left.iter()
            .flat_map(|[from, to]| {
                right.iter().filter_map(move |[first, last]| {
                    let (first, last) = ((*from).max(*first), (*to).min(*last));
                    (first <= last).then_some([first, last])
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(numbers: impl IntoIterator<Item = u64>) -> Held {
        Held::by(&numbers.into_iter().map(|number| {
            let item = json!({"id":format!("wqi_{number:020}"),"title":"Made up","status":"todo","number":number});
            Arc::new(store::Item::read("usr_you", &item).expect("an item"))
        }).collect::<Vec<_>>())
    }

    /// The main began with an empty list or was put back to an earlier day: it holds numbers in reserve
    /// that items have which came to it since.
    #[test]
    fn a_number_in_reserve_that_an_item_has_is_not_given_out() {
        let scope = Scope { setup: None, lease: None, independent: true };
        let give = |fields: Value, count: usize, held: Held| {
            let mut ledger = Ledger::read(fields.as_object().expect("fields").clone(), held.highest());
            let given = ledger.allocate(&scope, count, &held, 0).unwrap();
            (given, ledger.leases)
        };
        let reserve = json!({"next":51,"leases":[[2,50]],"used":[[1,1]]});
        assert_eq!(give(reserve.clone(), 2, numbered(1..=40)), (vec![41, 42], vec![[43, 50]]));
        // One made elsewhere with a number far on takes nothing else out of it.
        assert_eq!(give(reserve.clone(), 2, numbered([1, 3, 700])), (vec![2, 4], vec![[5, 50]]));
        // More came than it holds in reserve: the next blocks are gone through as well.
        assert_eq!(give(reserve, 1, numbered(1..=160)), (vec![161], vec![[162, 200]]));
    }
}
