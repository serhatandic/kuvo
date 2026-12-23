//! A bot's model in words (`modelWords` in `kuvo/bots`). The models this computer runs are read
//! beside the list, never waited on by it: what was last read words the rows, and one that comes
//! out otherwise is a change the list's followers hear.

use std::{
    collections::BTreeSet,
    sync::Mutex,
    time::{Duration, Instant},
};

use kuvo_engine::OfferedModels;
use kuvo_protocol::bot_words;
use serde_json::Value;

use super::{Bots, reach::{Usable, model_named}};

/// The soonest the models are read again: a list asked for often reads them once.
const AGAIN: Duration = Duration::from_secs(5);

/// The models as last read here.
#[derive(Clone, Debug, Default, PartialEq)]
struct Names {
    models: Vec<Usable>,
    signed_out: BTreeSet<String>,
    /// Some are still being listed: one not among them may only be late.
    listing: bool,
}

#[derive(Default)]
pub(super) struct State(Mutex<Kept>);

#[derive(Default)]
struct Kept {
    names: Option<Names>,
    reading: bool,
    read: Option<Instant>,
    /// Counts a bot's model changes: a read begun before one doesn't speak for it.
    changes: u64,
}

impl Names {
    fn of(offered: &OfferedModels) -> Self {
        Self {
            models: offered.models.iter().filter_map(Usable::of).collect(),
            signed_out: offered.signed_out.clone(),
            listing: offered.agents_listing,
        }
    }

    /// `model` in words; none where its name isn't known here.
    fn words(&self, model: &Value) -> Option<String> {
        if let Some(named) = model_named(model, &self.models) {
            return Some(bot_words::model(&named.name, model["variant"].as_str(), !named.efforts.is_empty()));
        }
        // (Gone only where its provider's models are known: one that can't be read says nothing.)
        let provider = model["providerID"].as_str()?;
        let known = self.signed_out.contains(provider) || self.models.iter().any(|each| each.provider == provider);
        (known && !self.listing).then(|| bot_words::NO_MODEL_THERE.to_owned())
    }
}

impl Bots {
    /// Each bot here with its model in words, as far as they're known now.
    pub(super) fn word_models(&self, rows: &mut [Value]) {
        let names = self.inner.model_names.0.lock().expect("model names").names.clone();
        for row in rows.iter_mut().filter(|row| row["unfinished"] != true) {
            let words = match row.get("model") {
                None => Some(bot_words::NO_MODEL.to_owned()),
                Some(model) => names.as_ref().and_then(|names| names.words(model)),
            };
            if let Some(words) = words {
                row["modelWords"] = words.into();
            }
        }
        if rows.iter().any(|row| row.get("model").is_some()) {
            self.read_model_names();
        }
    }

    /// A bot is being given another model: the names kept may be from before it was offered.
    pub(super) fn forget_model_names(&self) {
        let mut kept = self.inner.model_names.0.lock().expect("model names");
        (kept.names, kept.read) = (None, None);
        kept.changes += 1;
    }

    fn read_model_names(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let changes = {
            let mut kept = self.inner.model_names.0.lock().expect("model names");
            if kept.reading || kept.read.is_some_and(|read| read.elapsed() < AGAIN) {
                return;
            }
            kept.reading = true;
            kept.changes
        };
        let bots = self.clone();
        runtime.spawn(async move {
            // (However the read ends, the next may begin.)
            let reading = Reading(&bots);
            let names = Names::of(&bots.inner.engine.offered_models().await);
            let news = {
                let mut kept = bots.inner.model_names.0.lock().expect("model names");
                let current = kept.changes == changes;
                let news = !current || kept.names.as_ref() != Some(&names);
                if current {
                    (kept.names, kept.read) = (Some(names), Some(Instant::now()));
                }
                news
            };
            drop(reading);
            if news {
                bots.changed();
            }
        });
    }
}

struct Reading<'a>(&'a Bots);

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        if let Ok(mut kept) = self.0.inner.model_names.0.lock() {
            kept.reading = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn names(models: &[Value]) -> Names {
        Names {
            models: models.iter().filter_map(Usable::of).collect(),
            signed_out: BTreeSet::from(["antigravity".to_owned()]),
            listing: false,
        }
    }

    #[test]
    fn a_bots_model_is_named_with_its_effort_and_called_gone_only_where_thats_known() {
        let mut names = names(&[
            json!({"providerID": "claude-code", "id": "opus", "name": "Opus 5.5", "efforts": ["high", "xhigh"], "aliases": ["default"]}),
            json!({"providerID": "claude-code", "id": "haiku", "name": "Haiku 5.5", "efforts": []}),
        ]);
        let words = |names: &Names, model: Value| names.words(&model);
        assert_eq!(words(&names, json!({"providerID": "claude-code", "id": "opus", "variant": "xhigh"})).as_deref(), Some("Opus 5.5 · Extra"));
        assert_eq!(words(&names, json!({"providerID": "claude-code", "id": "default"})).as_deref(), Some("Opus 5.5 · Default"));
        assert_eq!(words(&names, json!({"providerID": "claude-code", "id": "haiku"})).as_deref(), Some("Haiku 5.5"));
        let gone = json!({"providerID": "claude-code", "id": "opus-3"});
        assert_eq!(words(&names, gone.clone()).as_deref(), Some("Model unavailable"));
        assert_eq!(words(&names, json!({"providerID": "antigravity", "id": "grok"})).as_deref(), Some("Model unavailable"), "signed out");
        assert_eq!(words(&names, json!({"providerID": "openai", "id": "gpt-6"})), None, "its provider couldn't be read: not known");
        names.listing = true;
        assert_eq!(words(&names, gone), None, "still being listed: not known");
    }
}
