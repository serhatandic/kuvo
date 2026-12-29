//! Probe only an owner whose presence is unknown, never with the waiting draft.
use super::*;

#[derive(Default)]
pub(super) struct Probes(Mutex<BTreeMap<ComputerKey, Probe>>);

struct Probe {
    next: Instant,
    delay: Duration,
}

impl Probes {
    fn due(&self, peer: ComputerKey, now: Instant) -> bool {
        let mut probes = self.0.lock().unwrap();
        probes.retain(|_, entry| entry.next + Duration::from_secs(300) > now);
        let entry = probes.entry(peer).or_insert(Probe {
            next: now,
            delay: Duration::from_secs(5),
        });
        if entry.next > now {
            return false;
        }
        entry.next = now + entry.delay;
        entry.delay = (entry.delay * 2).min(Duration::from_secs(300));
        true
    }
}

impl Handle {
    /// The setup actor tells us as soon as mail arrives from this computer. A
    /// rental takes the custody path instead. A removed member must be refused.
    pub fn delivery_away(&self, peer: ComputerKey) -> bool {
        let view = self.reader.view();
        view.roster.member(&peer).is_some()
            && !self.is_rental(&peer)
            && (!view.relay_connected || view.reach.departed(&encode(&peer)))
    }

    pub(super) async fn before_delivery(
        &self,
        peer: ComputerKey,
        setup: &str,
    ) -> Result<(), Error> {
        let (_, host) = self.address(peer, setup)?;
        let view = self.reader.view();
        let relay = self.relay.as_ref().ok_or(Error::Offline)?;
        let connection = relay.connection().ok_or(Error::Offline)?;
        if view.reach.departed(&encode(&peer)) {
            return Err(Error::Unreachable);
        }
        let key = encode(&peer);
        if view.confirmed_announcement(&key).is_none() || view.peer_is_away(&key, self.reader.now())
        {
            if !self.probes.due(peer, Instant::now()) {
                return Err(Error::Unreachable);
            }
            // An earlier "unreachable" only answers one send. Bracket an
            // empty send with echoes. A closed channel means the last echo
            // came back only if we are still on the very same connection.
            let (failure, passed) = tokio::sync::oneshot::channel();
            relay.sender.probe(host.address, failure).await?;
            if !matches!(
                tokio::time::timeout(Duration::from_secs(5), passed).await,
                Ok(Err(_))
            ) || relay.connection() != Some(connection)
                || self.reader.view().reach.departed(&key)
            {
                return Err(Error::Unreachable);
            }
        }
        self.probes.0.lock().unwrap().remove(&peer);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_presence_is_checked_once_per_computer_and_less_often() {
        let probes = Probes::default();
        let mut now = Instant::now();
        for delay in [5, 10, 20, 40, 80, 160, 300, 300] {
            assert!(probes.due([1; 32], now));
            assert!(probes.due([2; 32], now));
            assert!(!probes.due([1; 32], now));
            now += Duration::from_secs(delay);
            assert!(!probes.due([1; 32], now - Duration::from_millis(1)));
        }
    }
}
