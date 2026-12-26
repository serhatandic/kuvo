//! What many rows come to, so one that's added, changed or lost shows: they're put into 256 groups
//! by a hash of their ID, each group has a digest, and all of them come to one. A change reads and
//! counts again only the groups it touches.
//!
//! The digests are kept on disks and compared between computers: they never change.

use sha2::{Digest as _, Sha256};

pub const GROUPS: usize = 256;

/// SHA-256.
pub type Digest = [u8; 32];

/// A group's digest, and how many rows it has.
pub type Counted = (Digest, u64);

pub fn group_of(id: &str) -> u8 {
    Sha256::digest(id)[0]
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A group as its rows are counted, in the order of their IDs' bytes.
#[derive(Clone, Default)]
pub struct Group {
    hash: Sha256,
    rows: u64,
}

impl Group {
    pub fn row(&mut self, id: &str, row: &Digest) {
        self.hash.update((id.len() as u64).to_be_bytes());
        self.hash.update(id);
        self.hash.update(row);
        self.rows += 1;
    }

    pub fn counted(self) -> Counted {
        (self.hash.finalize().into(), self.rows)
    }
}

/// Every group without a row.
pub fn none() -> Vec<Counted> {
    vec![Group::default().counted(); GROUPS]
}

/// How many rows the groups have, and what they come to in hex: the groups in order, each as many
/// bytes as the next, after the count, so no two sets of rows come to one.
pub fn all(domain: &[u8], groups: &[Counted]) -> (u64, String) {
    let count = groups.iter().map(|(_, rows)| rows).sum::<u64>();
    let mut all = Sha256::new();
    all.update(domain);
    all.update(count.to_be_bytes());
    for (digest, _) in groups {
        all.update(digest);
    }
    (count, hex(&all.finalize()))
}
