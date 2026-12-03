//! The menu's projection of the account rows published by the plan-limits service.

use std::{collections::BTreeSet, sync::Arc};

use kuvo_protocol::routes::types::{
    GetKuvoBoxAtWorkStatus200ComputersItemRingsItem as Rings,
    GetKuvoBoxAtWorkStatus200ComputersItemRingsItemLong as Ring,
};
use serde_json::{Number, Value};
use tokio::sync::watch;

#[derive(Clone, Debug, PartialEq)]
pub struct RingsOn {
    pub rings: Rings,
    on: BTreeSet<String>,
}

impl RingsOn {
    pub fn on(&self, key: &str, here: bool) -> bool {
        !key.is_empty() && self.on.contains(key) || here && self.on.contains("here")
    }
}

/// The same local-clock form as a usage card's moment: today, this week, or a date.
fn reset_of(value: &Value, now: u64, zone: jiff::tz::TimeZone) -> Option<String> {
    let at = jiff::Timestamp::from_millisecond(value["resetsAt"].as_i64()?)
        .ok()?
        .to_zoned(zone.clone());
    let now = jiff::Timestamp::from_millisecond(i64::try_from(now).ok()?)
        .ok()?
        .to_zoned(zone);
    let date = now.date();
    let then = at.date();
    let format = if then == date {
        "%H:%M"
    } else if then > date && then <= date.checked_add(jiff::Span::new().days(6)).ok()? {
        "%a %H:%M"
    } else if then.year() == date.year() {
        "%b %-d, %H:%M"
    } else {
        "%b %-d, %Y, %H:%M"
    };
    Some(at.strftime(format).to_string())
}

fn ring_of(value: &Value, card: &Value, now: u64) -> Option<Ring> {
    let line = card["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|line| line["window"] == value["window"] && value["window"].is_string());

    Some(Ring {
        used: Number::from_f64(value["used"].as_f64()?.clamp(0.0, 1.0))?,
        level: value["level"].as_str()?.to_owned(),
        tone: line
            .and_then(|line| line["tone"].as_str())
            .map(str::to_owned),
        reset: reset_of(value, now, jiff::tz::TimeZone::system()),
        state: value["state"].as_str().map(str::to_owned),
        read_at: value["readAt"].as_u64().map(Number::from),
        fresh_until: value["freshUntil"].as_u64().map(Number::from),
    })
}

fn rings_of(row: &Value, now: u64) -> Option<RingsOn> {
    if row["ended"] == true {
        return None;
    }
    let card = &row["card"];
    let short = ring_of(&row["rings"]["short"], card, now);
    let long = ring_of(&row["rings"]["long"], card, now);
    // The account's reset is a fallback for a ring. Do not lend a different
    // window's reset to one whose reset is unknown.
    let severity = |ring: &Ring| match ring.tone.as_deref() {
        Some("danger") => 0,
        Some("warning") => 1,
        Some("calm") => 2,
        _ => 3,
    };
    let reset = match (&short, &long) {
        (Some(s), Some(l)) if s.reset.is_some() && l.reset.is_some() => {
            if severity(l) < severity(s) {
                l.reset.clone()
            } else {
                s.reset.clone()
            }
        }
        (Some(s), None) => s.reset.clone(),
        (None, Some(l)) => l.reset.clone(),
        _ => None,
    };
    Some(RingsOn {
        rings: Rings {
            service: row["service"].as_str()?.to_owned(),
            title: row["title"].as_str()?.to_owned(),
            short,
            long,
            tone: card["tone"].as_str().map(str::to_owned),
            reset,
        },
        on: row["boxes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|computer| {
                if computer["here"] == true {
                    Some("here")
                } else {
                    computer["key"].as_str()
                }
            })
            .map(str::to_owned)
            .collect(),
    })
}

/// A resident's current plan-limit rows, including each account's computer membership.
/// The service publishes on readings, account removal and peer changes. Until it has a reading,
/// the Helper has no rings to draw; it does not fetch or infer account limits itself.
#[derive(Clone)]
pub struct MenuLimits(watch::Sender<Arc<Vec<RingsOn>>>, watch::Sender<u64>);

impl Default for MenuLimits {
    fn default() -> Self {
        Self(watch::channel(Arc::new(Vec::new())).0, watch::channel(0).0)
    }
}

impl MenuLimits {
    /// The menu feed is connected and may display these readings now.
    pub fn requested(&self) {
        self.1.send_modify(|n| *n = n.wrapping_add(1));
    }
    pub fn requests(&self) -> watch::Receiver<u64> {
        self.1.subscribe()
    }
    pub fn publish(&self, rows: &[Value], now: u64) {
        let rings: Vec<_> = rows.iter().filter_map(|row| rings_of(row, now)).collect();
        self.0.send_if_modified(|previous| {
            if **previous == rings {
                return false;
            }
            *previous = Arc::new(rings);
            true
        });
    }

    pub fn rings(&self) -> Arc<Vec<RingsOn>> {
        self.0.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<Vec<RingsOn>>> {
        self.0.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn menu_reset_uses_the_cards_today_week_and_date_forms() {
        let timestamp = |text: &str| text.parse::<jiff::Timestamp>().unwrap().as_millisecond();
        let now = timestamp("2026-12-02T11:00:00Z") as u64;
        for (at, expected) in [
            ("2026-12-02T16:47:00Z", "16:47"),
            ("2026-12-03T09:00:00Z", "Thu 09:00"),
            ("2026-12-09T09:00:00Z", "Dec 9, 09:00"),
            ("2027-01-02T09:00:00Z", "Jan 2, 2027, 09:00"),
        ] {
            let ring = json!({"resetsAt": timestamp(at)});
            assert_eq!(
                reset_of(&ring, now, jiff::tz::TimeZone::UTC).as_deref(),
                Some(expected)
            );
        }
        assert_eq!(reset_of(&json!({}), now, jiff::tz::TimeZone::UTC), None);
    }
}
