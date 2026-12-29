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
    // Old records had only the wall times. Unnumbered work already
    // waiting at upgrade inherits the delay, new work begins at one.
    #[serde(default)]
    number: u64,
    #[serde(default)]
    heard: Option<i64>,
    through: i64,
    not_before: i64,
}

impl Reader {
    /// The same lock guards the persisted delay and the in-flight answer.
    /// A direct user action may start over. Queues may do so only for a
    /// publication the previous attempt did not cover.
    pub(super) fn reserve_wake_locked(&self, peer: ComputerKey, newest: Option<u64>) -> bool {
        let heard = self.view().announcement(&encode(&peer)).and_then(|entry| entry.heard);
        let folder = copy_path(&self.run, &peer, "");
        reserve(&folder, self.now(), newest, heard).unwrap_or_else(|error| {
            eprintln!("Keeping the next sandbox start time: {error}");
            false
        })
    }
}

fn reserve(folder: &Path, now: i64, newest: Option<u64>, heard: Option<i64>) -> io::Result<bool> {
    let mut copies = PeerCopies::open(folder).map_err(io::Error::other)?;
    let last = copies.read(COPY).map_err(io::Error::other)?
        .and_then(|value| serde_json::from_value::<Delay>(value).ok());
    let mut attempts = 0;
    let mut number = newest.unwrap_or_default();
    if let Some(mut last) = last {
        number = number.max(last.number);
        if newest.is_some_and(|n| n <= last.number) && (heard.is_none() || heard == last.heard) {
            if now < last.through {
                // Move the remaining pause into the new clock once. Future
                // dates on a draft or an announcement cannot renew demand.
                let pause = last.not_before.saturating_sub(last.through);
                last.through = now;
                last.not_before = now.saturating_add(pause);
                copies.keep(COPY, &serde_json::to_value(&last)?, None).map_err(io::Error::other)?;
            }
            if now < last.not_before { return Ok(false); }
            attempts = last.attempts.min(MINUTES.len() - 1);
        }
    }
    let delay = Delay {
        attempts: attempts + 1, number, heard, through: now,
        not_before: now.saturating_add(MINUTES[attempts] * 60_000),
    };
    copies.keep(COPY, &serde_json::to_value(delay)?, None).map_err(io::Error::other)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_the_clock_back_does_not_grant_new_starts() {
        let run = tempfile::tempdir().unwrap();
        let at = 1_800_000_000_000;
        let send = |now| reserve(run.path(), now, Some(8), Some(at - 5)).unwrap();
        assert!(send(at));
        for n in 0..20 {
            assert!(!send(at - 3_600_000 + 3000 * n));
        }
        assert!(send(at - 3_600_000 + 60_000));
    }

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
            assert!(!reserve(&guest, now, 0, None).unwrap());
            now += minutes * 60_000;
            assert!(!reserve(&guest, now - 1, 0, None).unwrap());
        }
        assert!(reserve(&guest, now, 0, None).unwrap());
        assert!(reserve(&run.path().join("second"), now, 0, None).unwrap());
        assert!(reserve(&guest, now + 2, 1, None).unwrap());
        assert!(!reserve(&guest, now + 3, 1, None).unwrap());
        assert!(reserve(&guest, now + 60_002, 0, None).unwrap());
        assert!(reserve(&guest, now + 60_010, 0, Some(now + 60_005)).unwrap());
        assert!(!reserve(&guest, now + 60_011, 0, Some(now + 60_005)).unwrap());
    }
}
