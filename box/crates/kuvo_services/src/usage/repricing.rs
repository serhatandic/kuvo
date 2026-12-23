//! What the usage kept here asks of the price lists, and the prices it was counted with. A new list
//! is held against those, so only the usage of a model whose price changed is priced again.
use rusqlite::{Connection, params};
use serde_json::Value;
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// A table of priced usage.
pub(super) struct Part {
    name: &'static str,
    table: &'static str,
    /// All that a row's price takes from the lists: its models, as an indexed expression.
    /// (A changed expression needs a new index name, and a new `name`.)
    pub asks: &'static str,
    /// Which rows have a price.
    pub priced: &'static str,
    /// Bounds the rows asking for one thing.
    then: &'static str,
}

/// Usage records: whether it's Codex's own price, and the models to try (`estimate_body`).
pub(super) const EVENTS: Part = Part {
    name: "event",
    table: "event",
    asks: "(provider='codex')||COALESCE(CASE WHEN json_valid(body) THEN json_extract(body,'$.pricingModels') END,json_array(model))",
    priced: "human=0",
    then: "",
};
/// Calls in the coding agents' own logs: the agent, its model and the one it's priced as.
pub(super) const CALLS: Part = Part {
    name: "native_call",
    table: "native_call",
    asks: "kind||CASE WHEN json_valid(body) THEN json_array(json_extract(body,'$.model'),json_extract(body,'$.pricing_model')) ELSE '[]' END",
    priced: "1",
    then: ",at",
};
/// OpenCode's calls with a ChatGPT sign-in.
pub(super) const ENGINE: Part = Part {
    name: "engine_codex_call",
    table: "engine_codex_call",
    asks: "model",
    priced: "1",
    then: ",at",
};
/// Cursor's account-wide history.
pub(super) const CURSOR: Part = Part {
    name: "cursor_use",
    table: "cursor_use",
    asks: "model",
    priced: "1",
    then: ",day",
};

/// `parts` are there already.
pub(super) fn schema(db: &Connection, parts: &[Part]) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS usage_priced(part TEXT NOT NULL,asks TEXT NOT NULL,prices TEXT NOT NULL,PRIMARY KEY(part,asks)) WITHOUT ROWID;",
    )?;
    for Part { name, table, asks, priced, then } in parts {
        let only = if *priced == "1" { String::new() } else { format!(" WHERE {priced}") };
        db.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS {name}_asks ON {table}({asks}{then}){only};"
        ))?;
    }
    Ok(())
}

/// What the usage in `part` asks for whose `prices` aren't those it was counted with, or were never
/// kept. They're kept now: the caller prices that usage again in the same transaction.
pub(super) fn changed(
    db: &Connection,
    part: &Part,
    prices: impl Fn(&str) -> Value,
) -> Result<Vec<String>> {
    let Part { name, table, asks, priced, .. } = part;
    let mut kept = db
        .prepare("SELECT asks,prices FROM usage_priced WHERE part=?")?
        .query_map([name], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<BTreeMap<String, String>>>()?;
    // (From one to the next through the index: as many steps as there are different ones.)
    let from = format!("SELECT {asks} FROM {table} INDEXED BY {name}_asks WHERE {priced}");
    let mut next = db.prepare(&format!("{from} AND {asks}>?1 ORDER BY {asks} LIMIT 1"))?;
    let mut found = db
        .prepare(&format!("{from} ORDER BY {asks} LIMIT 1"))?
        .query_map([], |r| r.get::<_, String>(0))?
        .next()
        .transpose()?;
    let mut changed = Vec::new();
    while let Some(asked) = found {
        let now = serde_json::to_string(&prices(&asked))?;
        if kept.remove(&asked).as_ref() != Some(&now) {
            db.execute(
                "INSERT INTO usage_priced VALUES(?,?,?) ON CONFLICT(part,asks) DO UPDATE SET prices=excluded.prices",
                params![name, asked, now],
            )?;
            changed.push(asked.clone());
        }
        found = next
            .query_map([&asked], |r| r.get::<_, String>(0))?
            .next()
            .transpose()?;
    }
    // Nothing asks for these any more. Usage that does later is priced by the lists of that day.
    for asked in kept.keys() {
        db.execute(
            "DELETE FROM usage_priced WHERE part=? AND asks=?",
            params![name, asked],
        )?;
    }
    Ok(changed)
}

/// Every price kept is in doubt.
pub(super) fn forget(db: &Connection) -> rusqlite::Result<()> {
    db.execute("DELETE FROM usage_priced", [])?;
    Ok(())
}
