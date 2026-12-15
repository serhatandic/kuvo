//! Order the limits rail from Insights' account history. One human event starts a turn,
//! however many calls the agent makes. Older rollups still distinguish last use from none.
use super::*;
use std::time::Duration;

const WINDOW: i64 = 14 * DAY;

impl Service {
    pub(super) async fn follow_rail(self) {
        if self.history.is_none() {
            return;
        }
        loop {
            let read = self.clone();
            let next = tokio::task::spawn_blocking(move || {
                read.refresh_rail(kuvo_store::now_ms())
                    .map_err(|e| e.to_string())
            })
            .await;
            let delay = match next {
                Ok(Ok(Some(at))) => {
                    Duration::from_millis((at - kuvo_store::now_ms()).max(1) as u64)
                }
                Ok(Ok(None)) => {
                    self.rail_update.notified().await;
                    continue;
                }
                Ok(Err(error)) => {
                    eprintln!("Couldn't order the usage rail: {error}");
                    Duration::from_secs(60)
                }
                Err(_) => return,
            };
            tokio::select! {
                _ = self.rail_update.notified() => {}
                _ = timer_fires::sleep(Timer::UsageInsightsRefresh, delay) => {}
            }
        }
    }

    pub(super) fn refresh_rail(&self, now: i64) -> Result<Option<i64>> {
        let Some(history) = &self.history else {
            return Ok(None);
        };
        let _gate = self.hold();
        let db = self.open()?;
        let (keys, _) = self.keys(&self.scope(), None);
        // Only the person's messages, never a scan of the much larger call history.
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS event_turns ON event(computer,account,at) WHERE human=1;
             CREATE INDEX IF NOT EXISTS rollup_turns ON insight_rollup(computer,account,last) WHERE human=1;"
        )?;
        let mut query = db.prepare(
            "SELECT account,COUNT(*) FILTER (WHERE at>?2),MAX(at),MIN(at) FILTER (WHERE at>?2)
             FROM event WHERE human=1 AND account IS NOT NULL AND computer IN (SELECT value FROM json_each(?1)) AND at<=?3
             GROUP BY computer,account
             UNION ALL
             SELECT account,0,MAX(last),NULL FROM insight_rollup
             WHERE human=1 AND account IS NOT NULL AND computer IN (SELECT value FROM json_each(?1)) AND last<=?3
             GROUP BY computer,account"
        )?;
        let mut rows = query.query(params![serde_json::to_string(&keys)?, now - WINDOW, now])?;
        let mut accounts = BTreeMap::new();
        let mut next = None;
        let local = format!("{}/", self.alias());
        while let Some(row) = rows.next()? {
            // The local index may predate pairing. Peers already send their public computer key.
            let id: String = row.get(0)?;
            let account = match id.strip_prefix(&local) {
                Some(provider) => format!("{}/{provider}", self.key),
                None => id,
            };
            let usage = accounts
                .entry(account)
                .or_insert_with(super::super::limits::TurnUse::default);
            usage.turns += row.get::<_, u64>(1)?;
            usage.last = usage.last.max(row.get(2)?);
            if let Some(first) = row.get::<_, Option<i64>>(3)? {
                next = Some(next.unwrap_or(i64::MAX).min(first + WINDOW));
            }
        }
        history.limits.order_rail(accounts);
        Ok(next)
    }
}
