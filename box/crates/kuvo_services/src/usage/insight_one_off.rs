//! Calls Kuvo makes beside a conversation, whose agent keeps no record of them that could be read
//! later: counted as they're made, on the conversation they were made for.
use super::*;

/// The tokens of one such call. (Claude's cache writes here are its five-minute ones.)
#[derive(Clone, Copy, Debug, Default)]
pub struct OneOff {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Service {
    /// `call` names this one among the conversation's own; `provider` is its account here.
    pub fn count_one_off(&self, session: &str, call: &str, provider: &str, model: &str, used: OneOff, now: i64) -> Result<()> {
        let pricing = self.pricing()?;
        let _gate = self.hold();
        let mut db = self.open()?;
        // (Nothing else has this: it's on the disk before it counts.)
        db.pragma_update(None, "synchronous", "FULL")?;
        let tx = db.transaction()?;
        let mut seq = get(&tx, "sequence")?.and_then(|v| v.as_u64()).unwrap_or(0);
        let line = lineage::line_of(&tx, session)?;
        let computer = self.alias();
        let mut body = json!({
            "key":hash(&json!(["kuvo", session, call])),"at":now,"session":session,"call":call,
            "computer":computer,"provider":provider_name(provider),"account":format!("{computer}/{provider}"),
            "model":model,"skills":[],
            "tokens":{"input":used.input,"output":used.output,"cacheRead":used.cache_read,"cacheWrite5m":used.cache_write,"cacheWrite1h":0},
        });
        let title = kuvo_store::files::text_of(&self.home.join("agents/sessions").join(session).join("session.json"))
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|header| header["title"].as_str().map(str::to_owned));
        for (name, value) in [("title", title), ("bot", line.bot), ("botName", line.name), ("root", Some(line.root).filter(|root| root != session))] {
            if let Some(value) = value {
                body[name] = json!(value);
            }
        }
        if line.own {
            body["botOwn"] = json!(true);
        }
        let cost = estimate_body(&body, &pricing, now);
        let count = used.input + used.output + used.cache_write;
        save_event(
            &tx, &mut seq, now, body, cost, Some(count), Some(count + used.cache_read), Some(used.input),
            Some(used.cache_read), Some(used.cache_write), Some(used.output),
        )?;
        set(&tx, "sequence", &json!(seq))?;
        tx.commit()?;
        self.changed_index();
        Ok(())
    }
}
