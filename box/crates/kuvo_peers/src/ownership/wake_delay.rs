//! One clock for all the queued work for a rented computer. Only the queues
//! know whether work is still wanted. This record can never start a timer.
use super::*;
use crate::setup_lists::copy_path;
use kuvo_store::peer_copies::PeerCopies;
use std::path::Path;

const COPY: &str = "wake-delay-v1";
const MINUTES: [i64; 7] = [1, 2, 5, 10, 20, 40, 60];

#[derive(Serialize, Deserialize)]
struct Delay {
    attempts: usize,
    through: i64,
    not_before: i64,
}

impl Reader {
    /// Claim the next start just before asking the broker (including a
    /// custody hold). Pass the newest local send time in milliseconds, or
    /// zero for a retry. Joining a start in progress needs no reservation.
    pub fn reserve_wake(&self, peer: ComputerKey, newest: i64) -> bool {
        let _guard = self.wakes.lock().unwrap();
        self.reserve_wake_locked(peer, Some(newest))
    }

    /// Also called while installing the shared in-flight answer under the
    /// same lock. An explicit user attempt (None) starts a new sequence.
    /// A lost answer or a crash costs at most one pause.
    pub(super) fn reserve_wake_locked(&self, peer: ComputerKey, newest: Option<i64>) -> bool {
        let heard = self.view().announcement(&encode(&peer)).and_then(|entry| entry.heard);
        let folder = copy_path(&self.run, &peer, "");
        reserve(&folder, self.now(), newest, heard).unwrap_or_else(|error| {
            eprintln!("Keeping the next sandbox start time: {error}");
            false
        })
    }
}

fn reserve(folder: &Path, now: i64, newest: Option<i64>, heard: Option<i64>) -> io::Result<bool> {
    let mut copies = PeerCopies::open(folder).map_err(io::Error::other)?;
    let last = copies.read(COPY).map_err(io::Error::other)?
        .and_then(|value| serde_json::from_value::<Delay>(value).ok());
    // Both stamps are from this computer. Compare with the time of the
    // request, not the age of the oldest draft. Use the kept directory so
    // coming within reach still resets the delay after a restart.
    let mut attempts = 0;
    if let (Some(last), Some(newest)) = (last, newest)
        && last.through >= newest && heard.is_none_or(|at| at <= last.through)
        && last.through <= now
    {
        if now < last.not_before { return Ok(false); }
        attempts = last.attempts.min(MINUTES.len() - 1);
    }
    let delay = Delay {
        attempts: attempts + 1,
        through: now,
        not_before: now.saturating_add(MINUTES[attempts] * 60_000),
    };
    copies.keep(COPY, &serde_json::to_value(delay)?, None).map_err(io::Error::other)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_guest_keeps_one_delay_until_new_work_or_contact() {
        let run = tempfile::tempdir().unwrap();
        let reserve = |folder: &Path, now, newest, heard| reserve(folder, now, Some(newest), heard);
        let guest = run.path().join("first");
        let mut now = 1_800_000_000_000;
        // Re-open the database for every request, including a restart
        // immediately after saving the reservation but before the call.
        for minutes in [1, 2, 5, 10, 20, 40, 60, 60] {
            assert!(reserve(&guest, now, 0, None).unwrap());
            assert!(!reserve(&guest, now, now, None).unwrap());
            now += minutes * 60_000;
            assert!(!reserve(&guest, now - 1, 0, None).unwrap());
        }
        assert!(reserve(&guest, now, 0, None).unwrap());
        assert!(reserve(&run.path().join("second"), now, 0, None).unwrap());
        assert!(reserve(&guest, now + 2, now + 1, None).unwrap());
        assert!(!reserve(&guest, now + 3, now + 1, None).unwrap());
        assert!(reserve(&guest, now + 60_002, 0, None).unwrap());
        assert!(reserve(&guest, now + 60_010, 0, Some(now + 60_005)).unwrap());
        assert!(!reserve(&guest, now + 60_011, 0, Some(now + 60_005)).unwrap());
    }
}
