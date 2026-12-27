//! All views of the same section share the unworded page, the watch and the clock.
//! Only the data changes travel over the line. A beta 104 box still sends whole,
//! already worded pages and owns its clock.
use super::{Said, Sink};
use kuvo_protocol::activity::{self, Change};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(super) struct Recent(VecDeque<(String, Base, usize)>);

struct Base {
    revision: String,
    value: Value,
}

pub(super) struct Feed {
    pub route: String,
    readers: BTreeMap<u64, Sink>,
    base: Option<Base>,
    shown: Option<Value>,
    due: Option<i64>,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

impl Feed {
    pub fn open(route: String, recent: &mut Recent) -> Self {
        let base = recent
            .0
            .iter()
            .position(|(key, _, _)| key == &route)
            .and_then(|i| recent.0.remove(i))
            .map(|(_, page, _)| page);
        Self {
            route,
            readers: BTreeMap::new(),
            base,
            shown: None,
            due: None,
        }
    }

    pub fn request(&self) -> String {
        match &self.base {
            Some(page) => format!("{}&since={}", self.route, page.revision),
            None => self.route.clone(),
        }
    }

    pub fn join(&mut self, id: u64, reader: Sink) {
        if let Some(value) = &self.shown {
            reader(Said::Data(value.clone()));
        }
        self.readers.insert(id, reader);
    }

    pub fn leave(&mut self, id: u64, recent: &mut Recent) -> bool {
        self.readers.remove(&id);
        if !self.readers.is_empty() {
            return false;
        }
        if let Some(base) = self.base.take() {
            let bytes = base.value.to_string().len();
            recent.0.push_back((self.route.clone(), base, bytes));
            let mut total: usize = recent.0.iter().map(|(_, _, size)| size).sum();
            while recent.0.len() > 48 || total > 4 * 1024 * 1024 {
                total -= recent.0.pop_front().unwrap().2;
            }
        }
        true
    }

    fn tell(&self, said: Said) {
        for reader in self.readers.values() {
            reader(said.clone());
        }
    }

    fn draw(&mut self, now: i64) {
        let Some(base) = &self.base else { return };
        let mut page = base.value.clone();
        self.due = activity::words(&mut page, now as f64);
        if self.shown.as_ref() != Some(&page) {
            self.tell(Said::Data(page.clone()));
            self.shown = Some(page);
        }
    }

    pub fn tick(&mut self) -> Option<Duration> {
        let at = now();
        if self.due? <= at {
            self.draw(at);
        }
        Some(Duration::from_millis((self.due? - at).max(1) as u64))
    }

    /// None asks the line for just this page again.
    pub fn take(&mut self, said: Said) -> Option<()> {
        let Said::Data(value) = said else {
            if matches!(said, Said::Refused(_)) {
                self.shown = None;
                self.due = None;
            }
            self.tell(said);
            return Some(());
        };
        let Some(revision) = value["revision"].as_str() else {
            self.base = None;
            self.due = None;
            self.shown = Some(value.clone());
            self.tell(Said::Data(value));
            return Some(());
        };
        let page = if let Some(page) = value.get("page") {
            page.clone()
        } else {
            self.due = None;
            let mut base = self.base.take()?;
            if value["since"] != base.revision {
                return None;
            }
            serde_json::from_value::<Change>(value["changes"].clone())
                .ok()?
                .apply(&mut base.value)?;
            base.value
        };
        self.base = Some(Base {
            revision: revision.to_owned(),
            value: page,
        });
        self.draw(now());
        Some(())
    }
}
