//! What one logical turn used. Every native step has one bill, even if
//! the conversation shows its answer on both sides of a message.
use super::*;

#[derive(Default)]
pub(crate) struct Bills {
    steps: BTreeMap<String, Usage>,
    // Claude and ACP can separately report cost outside any step.
    // A usage report can also arrive without any assistant output.
    outside: Vec<Usage>,
    // At most one reading per agent slot. Attempts in this turn can
    // already have advanced it beyond the previous idle.
    readings: Map<String, Value>,
}

impl Bills {
    pub fn restore(&mut self, id: &str, row: &Value) {
        let kuvo = &row["metadata"]["kuvo"];
        let usage = if kuvo["nativeAttempt"] == true {
            if let Some(saved) = kuvo["attemptUsage"]["costReadings"].as_object() {
                self.readings.extend(saved.clone());
            }
            saved_usage(&kuvo["attemptUsage"])
        } else if row["type"] == "assistant" && kuvo["splitFrom"].is_null() {
            saved_usage(row)
        } else {
            None
        };
        if let Some(usage) = usage {
            self.steps.insert(id.to_owned(), usage);
        }
    }

    pub fn step(&mut self, id: Option<&str>, usage: Option<&Usage>) -> Option<Usage> {
        let Some(id) = id else {
            self.outside.extend(usage.cloned());
            return None;
        };
        if let Some(usage) = usage {
            self.steps.entry(id.to_owned()).or_insert_with(|| usage.clone());
        }
        self.steps.get(id).cloned()
    }

    pub fn cost(&mut self, cost: f64) {
        if cost.is_finite() && cost > 0.0 {
            self.outside.push(Usage { cost: Some(cost), ..Default::default() });
        }
    }

    pub fn reading(&mut self, provider: &str, header: &Map<String, Value>, counter: &str, previous: f64, total: f64, bill: bool) {
        let slot = crate::accounts::Provider::slot(provider);
        let last = self.readings.get(&slot)
            .or_else(|| header.get("costReadings")?.get(&slot));
        let before = match last {
            Some(last) if last["counter"] == counter => last["total"].as_f64().unwrap_or_default(),
            Some(_) => 0.0,
            None => previous,
        };
        // A restarted native counter can be smaller. A plan still
        // advances the counter, but its spend isn't a charge here.
        if bill { self.cost(if total >= before { total - before } else { total }); }
        self.readings.insert(slot, json!({"counter":counter, "total":total}));
    }

    pub fn next_attempt(&mut self, id: &str, mark: &mut Value) {
        if self.outside.is_empty() && self.readings.is_empty() { return }
        let mut charges = total(&Map::new(), self.outside.iter());
        if !self.readings.is_empty() { charges["costReadings"] = json!(self.readings); }
        self.steps.insert(id.to_owned(), saved_usage(&charges).expect("a usage total"));
        mark["attemptUsage"] = charges;
        self.outside.clear();
    }

    /// A checkpoint of the entire conversation, not an increment for a
    /// future resident to guess whether it should apply again.
    pub fn through(&self, header: &Map<String, Value>) -> Value {
        let mut totals = total(header, self.steps.values().chain(&self.outside));
        if !self.readings.is_empty() { totals["costReadings"] = json!(self.readings); }
        totals
    }

    pub fn install(header: &mut Map<String, Value>, totals: &Value) {
        header.insert("tokens".into(), totals["tokens"].clone());
        header.insert("cost".into(), totals["cost"].clone());
        if let Some(readings) = totals["costReadings"].as_object() {
            object(header, "costReadings").extend(readings.clone());
        }
    }
}

fn saved_usage(row: &Value) -> Option<Usage> {
    let tokens = &row["tokens"];
    tokens.is_object().then(|| Usage {
        input: tokens["input"].as_u64().unwrap_or_default(),
        output: tokens["output"].as_u64().unwrap_or_default(),
        reasoning: tokens["reasoning"].as_u64().unwrap_or_default(),
        cache_read: tokens["cache"]["read"].as_u64().unwrap_or_default(),
        cache_write: tokens["cache"]["write"].as_u64().unwrap_or_default(),
        cost: row["cost"].as_f64(),
        model: None,
    })
}

fn total<'a>(header: &Map<String, Value>, reports: impl Iterator<Item = &'a Usage>) -> Value {
    let mut total = Usage::default();
    let mut cost = 0.0;
    for used in reports {
        total.input = total.input.saturating_add(used.input);
        total.output = total.output.saturating_add(used.output);
        total.reasoning = total.reasoning.saturating_add(used.reasoning);
        total.cache_read = total.cache_read.saturating_add(used.cache_read);
        total.cache_write = total.cache_write.saturating_add(used.cache_write);
        cost += used.cost.filter(|n| n.is_finite() && *n > 0.0).unwrap_or_default();
    }
    let mut tokens = header.get("tokens").and_then(Value::as_object).cloned().unwrap_or_default();
    let add = |map: &mut Map<String, Value>, key: &str, n: u64| {
        let previous = map.get(key).and_then(Value::as_u64).unwrap_or_default();
        map.insert(key.into(), json!(previous.saturating_add(n)));
    };
    add(&mut tokens, "input", total.input);
    add(&mut tokens, "output", total.output);
    add(&mut tokens, "reasoning", total.reasoning);
    let cache = object(&mut tokens, "cache");
    add(cache, "read", total.cache_read);
    add(cache, "write", total.cache_write);
    let before = header.get("cost").and_then(Value::as_f64).unwrap_or_default();
    json!({"tokens":tokens,"cost":before+cost})
}
