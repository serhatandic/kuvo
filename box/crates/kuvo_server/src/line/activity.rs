//! A topic owns its current page. Keep a bounded set of recent bases so a
//! returning view can ask for the difference, even on a new line.
use super::Caller;
use kuvo_protocol::activity::Change;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) struct Page {
    revision: String,
    value: Value,
}

struct Saved {
    owner: Caller,
    route: String,
    page: Arc<Page>,
    bytes: usize,
    at: Instant,
}

#[derive(Default)]
pub(super) struct Recent(VecDeque<Saved>);

impl Recent {
    pub(super) fn tell(
        &mut self,
        owner: &Caller,
        route: &str,
        current: &mut Option<Arc<Page>>,
        revision: String,
        value: Value,
    ) -> Value {
        let (path, query) = route.split_once('?').expect("opted in");
        let since = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("since="));
        let previous = current.as_deref().or_else(|| {
            self.0
                .iter()
                .rev()
                .find(|saved| {
                    Some(saved.page.revision.as_str()) == since
                        && saved.route == path
                        && saved.owner.same_owner(owner)
                        && saved.at.elapsed() < Duration::from_secs(600)
                })
                .map(|saved| &*saved.page)
        });
        let reply = match previous {
            Some(base) => {
                json!({"revision":revision, "since":base.revision, "changes":Change::between(&base.value, &value)})
            }
            None => json!({"revision":revision, "page":value}),
        };
        let bytes = value.to_string().len();
        let page = Arc::new(Page { revision, value });
        *current = Some(page.clone());
        self.0.push_back(Saved {
            owner: owner.clone(),
            route: path.into(),
            page,
            bytes,
            at: Instant::now(),
        });
        let mut total: usize = self.0.iter().map(|entry| entry.bytes).sum();
        while self.0.len() > 48 || total > 4 * 1024 * 1024 {
            total -= self.0.pop_front().unwrap().bytes;
        }
        reply
    }
}
