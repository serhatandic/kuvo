//! An ordered map whose copies share what they have in common: the list's rows, kept in runs of a
//! few dozen, each run shared until a row in it changes. Each change of the list is handed to its
//! readers as a new revision, and copying 2,000 rows for each one cost what the change itself
//! didn't (#5346): now a revision copies a run's pointer for every few dozen rows, and a change
//! copies the one run it's in.

use std::{collections::BTreeMap, ops::Index, sync::Arc};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A run splits in two beyond twice this many rows, and joins a neighbour below a quarter of it.
const RUN: usize = 64;

#[derive(Clone)]
pub struct Rows<K, V> {
    runs: Vec<Arc<BTreeMap<K, V>>>,
    len: usize,
}

impl<K, V> Default for Rows<K, V> {
    fn default() -> Self {
        Self { runs: Vec::new(), len: 0 }
    }
}

impl<K: Ord + Clone, V: Clone> Rows<K, V> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The run that holds `key`, or would: the last one starting at or before it (the first, for a
    /// key before every run).
    fn run_of<Q>(&self, key: &Q) -> usize
    where
        K: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let after = self.runs.partition_point(|run| {
            run.first_key_value().is_some_and(|(first, _)| first.borrow() <= key)
        });
        after.saturating_sub(1)
    }

    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.runs.get(self.run_of(key))?.get(key)
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.get(key).is_some()
    }

    /// The row to change in place: only its run is copied, when another revision shares it.
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let at = self.run_of(key);
        let run = self.runs.get_mut(at)?;
        if !run.contains_key(key) {
            return None;
        }
        Arc::make_mut(run).get_mut(key)
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        if self.runs.is_empty() {
            self.runs.push(Arc::new(BTreeMap::from([(key, value)])));
            self.len = 1;
            return None;
        }
        let at = self.run_of(&key);
        let run = Arc::make_mut(&mut self.runs[at]);
        let before = run.insert(key, value);
        if before.is_none() {
            self.len += 1;
        }
        if run.len() > 2 * RUN {
            let middle = run.keys().nth(run.len() / 2).expect("a run that long has a middle").clone();
            let upper = run.split_off(&middle);
            self.runs.insert(at + 1, Arc::new(upper));
        }
        before
    }

    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let at = self.run_of(key);
        if !self.runs.get(at)?.contains_key(key) {
            return None;
        }
        let removed = Arc::make_mut(&mut self.runs[at]).remove(key);
        self.len -= 1;
        self.settle(at);
        removed
    }

    /// Join a run that's grown short to a neighbour, or drop it once it's empty.
    fn settle(&mut self, at: usize) {
        let short = self.runs[at].len();
        if short == 0 {
            self.runs.remove(at);
            return;
        }
        if short >= RUN / 4 {
            return;
        }
        let with = if at + 1 < self.runs.len() { at + 1 } else if at > 0 { at - 1 } else { return };
        if self.runs[with].len() + short > 2 * RUN {
            return;
        }
        let (low, high) = (at.min(with), at.max(with));
        let upper = self.runs.remove(high);
        let lower = Arc::make_mut(&mut self.runs[low]);
        lower.extend(Arc::unwrap_or_clone(upper));
    }

    pub fn clear(&mut self) {
        self.runs.clear();
        self.len = 0;
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&K, &V)> + Clone {
        self.runs.iter().flat_map(|run| run.iter())
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &K> + Clone {
        self.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &V> + Clone {
        self.iter().map(|(_, value)| value)
    }

    /// The rows from `from` on, in order.
    pub fn range_from(&self, from: K) -> impl Iterator<Item = (&K, &V)> {
        let at = self.run_of(&from);
        self.runs
            .get(at..)
            .unwrap_or_default()
            .iter()
            .flat_map(|run| run.iter())
            .skip_while(move |(key, _)| **key < from)
    }

    /// The rows that differ from `old`'s (changed or come, by pointer for a shared run), and the keys
    /// `old` has that this hasn't: what changed between two revisions, without looking at the runs
    /// they still share.
    pub fn changed_since<'a>(
        &'a self,
        old: &'a Self,
        same: impl Fn(&V, &V) -> bool + 'a,
    ) -> (Vec<(&'a K, &'a V)>, Vec<&'a K>) {
        let shared: std::collections::HashSet<*const BTreeMap<K, V>> =
            old.runs.iter().map(Arc::as_ptr).collect();
        let kept: std::collections::HashSet<*const BTreeMap<K, V>> =
            self.runs.iter().map(Arc::as_ptr).collect();
        let changed = self
            .runs
            .iter()
            .filter(|run| !shared.contains(&Arc::as_ptr(run)))
            .flat_map(|run| run.iter())
            .filter(|(key, value)| old.get(*key).is_none_or(|before| !same(before, value)))
            .collect();
        let gone = old
            .runs
            .iter()
            .filter(|run| !kept.contains(&Arc::as_ptr(run)))
            .flat_map(|run| run.keys())
            .filter(|key| !self.contains_key(*key))
            .collect();
        (changed, gone)
    }
}

impl<'a, K: Ord + Clone, V: Clone> IntoIterator for &'a Rows<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = std::iter::FlatMap<
        std::slice::Iter<'a, Arc<BTreeMap<K, V>>>,
        std::collections::btree_map::Iter<'a, K, V>,
        fn(&'a Arc<BTreeMap<K, V>>) -> std::collections::btree_map::Iter<'a, K, V>,
    >;

    fn into_iter(self) -> Self::IntoIter {
        fn of_run<K, V>(run: &Arc<BTreeMap<K, V>>) -> std::collections::btree_map::Iter<'_, K, V> {
            run.iter()
        }
        self.runs.iter().flat_map(of_run as fn(&'a Arc<BTreeMap<K, V>>) -> std::collections::btree_map::Iter<'a, K, V>)
    }
}

impl<K: std::fmt::Debug, V: std::fmt::Debug> std::fmt::Debug for Rows<K, V> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_map().entries(self.runs.iter().flat_map(|run| run.iter())).finish()
    }
}

impl<K: PartialEq, V: PartialEq> PartialEq for Rows<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && self.runs.iter().flat_map(|run| run.iter()).eq(other.runs.iter().flat_map(|run| run.iter()))
    }
}

impl<K: Ord + Clone, V: Clone> FromIterator<(K, V)> for Rows<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(rows: I) -> Self {
        let all: BTreeMap<K, V> = rows.into_iter().collect();
        let len = all.len();
        let mut runs = Vec::with_capacity(len / RUN + 1);
        let mut run = BTreeMap::new();
        for (key, value) in all {
            run.insert(key, value);
            if run.len() == RUN {
                runs.push(Arc::new(std::mem::take(&mut run)));
            }
        }
        if !run.is_empty() {
            runs.push(Arc::new(run));
        }
        Self { runs, len }
    }
}

impl<K: Ord + Clone, V: Clone, Q> Index<&Q> for Rows<K, V>
where
    K: std::borrow::Borrow<Q>,
    Q: Ord + ?Sized,
{
    type Output = V;

    fn index(&self, key: &Q) -> &V {
        self.get(key).expect("no such row")
    }
}

impl<K: Ord + Clone + Serialize, V: Clone + Serialize> Serialize for Rows<K, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.iter())
    }
}

impl<'de, K: Ord + Clone + Deserialize<'de>, V: Clone + Deserialize<'de>> Deserialize<'de> for Rows<K, V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(BTreeMap::<K, V>::deserialize(deserializer)?.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows kept in runs read, change and go as one map does, whatever came and went, and a copy
    /// keeps what it had while the other changes.
    #[test]
    fn rows_in_runs_behave_as_one_map_and_copies_share_what_they_have_in_common() {
        let mut rows = Rows::<String, u64>::default();
        let mut plain = BTreeMap::<String, u64>::new();
        // (A fixed walk through keys, coming and going, so runs split and join.)
        let mut seed = 7u64;
        for step in 0..20_000u64 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let key = format!("ses_{:04}", (seed >> 33) % 1500);
            if (seed >> 20) % 3 == 0 {
                assert_eq!(rows.remove(key.as_str()), plain.remove(&key));
            } else {
                assert_eq!(rows.insert(key.clone(), step), plain.insert(key, step));
            }
            if step % 997 == 0 {
                assert!(rows.iter().map(|(k, v)| (k.clone(), *v)).eq(plain.clone()));
                assert_eq!(rows.len(), plain.len());
                assert!(rows.runs.iter().all(|run| !run.is_empty() && run.len() <= 2 * RUN));
            }
        }
        assert!(rows.iter().map(|(k, v)| (k.clone(), *v)).eq(plain.clone()));
        for key in ["ses_0000", "ses_0750", "ses_1499", "ses_9999", "a", "z"] {
            assert_eq!(rows.get(key), plain.get(key));
            assert!(rows.range_from(key.to_owned()).map(|(k, _)| k.clone()).eq(plain.range(key.to_owned()..).map(|(k, _)| k.clone())));
        }

        let before = rows.clone();
        let some = rows.keys().nth(rows.len() / 2).unwrap().clone();
        *rows.get_mut(some.as_str()).unwrap() += 1;
        rows.insert("ses_new".into(), 1);
        let first = rows.keys().next().unwrap().clone();
        rows.remove(first.as_str());
        assert_eq!(before.get(some.as_str()).map(|v| v + 1), rows.get(some.as_str()).copied());
        let (changed, gone) = rows.changed_since(&before, |a, b| a == b);
        let mut changed = changed.into_iter().map(|(k, _)| k.clone()).collect::<Vec<_>>();
        changed.sort();
        assert_eq!(changed, vec![some, "ses_new".to_owned()]);
        assert_eq!(gone, vec![&first]);
        // (All but the runs changed are the same ones.)
        let shared = rows.runs.iter().filter(|run| before.runs.iter().any(|old| Arc::ptr_eq(old, run))).count();
        assert!(shared + 3 >= rows.runs.len(), "{shared} of {} runs shared", rows.runs.len());
    }
}
