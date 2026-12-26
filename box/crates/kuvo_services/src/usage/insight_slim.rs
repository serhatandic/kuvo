//! A usage record's body is kept without the values its columns already hold (#5574): each such
//! field stays in its place with a `0`, so the body is rebuilt exactly as it was, byte for byte
//! (its text is compared to tell a change, and its fields' order is its own). A body is slimmed
//! only when it rebuilds to the same text; any other is kept whole, and rebuilding a whole body
//! leaves it as it is.
use rusqlite::Row;
use serde_json::{Map, Value};

/// The columns a record's body is rebuilt from, in this order, after its `body`.
pub(super) const MIRRORED: &str =
    "key,at,session,computer,provider,bot,bot_name,title,account,model,agent,supersedes,skills";

/// The fields a column holds as the body's own string, by column order.
const TEXT: [&str; 11] = [
    "key",
    "session",
    "computer",
    "provider",
    "bot",
    "botName",
    "title",
    "account",
    "model",
    "agent",
    "supersedes",
];

/// What a record's columns hold of its body.
#[derive(Debug, Clone, Default)]
pub(super) struct Mirror {
    at: Option<i64>,
    /// By `TEXT`.
    text: [Option<String>; 11],
    /// The skills column: the body's own `skills`, as JSON (`[]` without them).
    skills: Option<String>,
}

impl Mirror {
    /// From a row whose columns from `start` are `MIRRORED`.
    /// (A column of another type than its body's field holds nothing of it: the field was kept.)
    pub(super) fn read(row: &Row<'_>, start: usize) -> rusqlite::Result<Self> {
        use rusqlite::types::Value as Sql;
        let text = |i: usize| -> rusqlite::Result<Option<String>> {
            Ok(match row.get::<_, Sql>(i)? {
                Sql::Text(text) => Some(text),
                _ => None,
            })
        };
        let mut texts: [Option<String>; 11] = Default::default();
        texts[0] = text(start)?;
        for (i, slot) in texts.iter_mut().enumerate().skip(1) {
            *slot = text(start + i + 1)?;
        }
        Ok(Self {
            at: match row.get::<_, Sql>(start + 1)? {
                Sql::Integer(at) => Some(at),
                _ => None,
            },
            text: texts,
            skills: text(start + 12)?,
        })
    }

    /// As the record's columns are written from its body.
    pub(super) fn of(body: &Value) -> Self {
        Self {
            at: body["at"].as_i64(),
            text: TEXT.map(|name| body[name].as_str().map(str::to_owned)),
            skills: serde_json::to_string(body.get("skills").unwrap_or(&Value::Array(vec![]))).ok(),
        }
    }

    /// From the values written to the columns: `text` by `TEXT`.
    pub(super) fn new(at: Option<i64>, text: [Option<&str>; 11], skills: String) -> Self {
        Self {
            at,
            text: text.map(|value| value.map(str::to_owned)),
            skills: Some(skills),
        }
    }

    pub(super) fn bot(&self) -> Option<&str> {
        self.text[4].as_deref()
    }

    /// A text column written again.
    pub(super) fn set(&mut self, name: &str, value: Option<&str>) {
        if let Some(i) = TEXT.iter().position(|field| *field == name) {
            self.text[i] = value.map(str::to_owned);
        }
    }

    /// The fields the columns hold, with their values.
    fn fields(&self) -> impl Iterator<Item = (&'static str, Value)> + '_ {
        let at = self.at.map(|at| ("at", Value::from(at)));
        let skills = self
            .skills
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .map(|v| ("skills", v));
        TEXT.iter()
            .zip(&self.text)
            .filter_map(|(name, value)| Some((*name, Value::String(value.clone()?))))
            .chain(at)
            .chain(skills)
    }
}

fn placeholder() -> Value {
    Value::from(0)
}

/// The body to store: without the values the columns hold, if it rebuilds to the same text.
pub(super) fn slim(body: &str, mirror: &Mirror) -> String {
    let Ok(Value::Object(mut fields)) = serde_json::from_str::<Value>(body) else {
        return body.to_owned();
    };
    let mut slimmed = false;
    for (name, value) in mirror.fields() {
        if let Some(kept) = fields.get_mut(name)
            && *kept == value
        {
            *kept = placeholder();
            slimmed = true;
        }
    }
    if !slimmed {
        return body.to_owned();
    }
    let Ok(text) = serde_json::to_string(&fields) else {
        return body.to_owned();
    };
    if full(&text, mirror) == body {
        text
    } else {
        body.to_owned()
    }
}

/// The record's body as it was written: its stored body with the columns' values put back.
pub(super) fn full(body: &str, mirror: &Mirror) -> String {
    // (Most bodies hold a placeholder; one with none is returned as it is, not written again.)
    if !body.contains(":0") {
        return body.to_owned();
    }
    let Ok(Value::Object(mut fields)) = serde_json::from_str::<Value>(body) else {
        return body.to_owned();
    };
    if !fill(&mut fields, mirror) {
        return body.to_owned();
    }
    serde_json::to_string(&fields).unwrap_or_else(|_| body.to_owned())
}

fn fill(fields: &mut Map<String, Value>, mirror: &Mirror) -> bool {
    let mut filled = false;
    for (name, value) in mirror.fields() {
        // (A zero the column holds too is left as it is.)
        if let Some(kept) = fields.get_mut(name)
            && *kept == placeholder()
            && value != placeholder()
        {
            *kept = value;
            filled = true;
        }
    }
    filled
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round(body: &Value) -> (String, String) {
        let text = serde_json::to_string(body).unwrap();
        let mirror = Mirror::of(body);
        let slimmed = slim(&text, &mirror);
        assert_eq!(full(&slimmed, &mirror), text, "rebuilt from {slimmed}");
        (text, slimmed)
    }

    #[test]
    fn a_record_rebuilds_to_its_own_text_in_its_own_order() {
        // A portable record, then one read from a coding agent's log: its fields came in a
        // different order (one moved by a removal), and some hold zeros of their own.
        let mut native = json!({"key":"k1","at":1_700_000_000_000_i64,"session":"ses_a","call":"c",
            "computer":"first","provider":"claude","account":"first/claude-code","title":"A title",
            "bot":"bot_a","botName":"Bot","model":"claude-opus-4-6","agent":"build","skills":["review"],
            "tokens":{"input":0,"output":0},"partial":true,"botOwn":true});
        let (text, slimmed) = round(&native);
        assert!(slimmed.len() * 3 < text.len() * 2, "{slimmed}");
        native["supersedes"] = json!("k0");
        native.as_object_mut().unwrap().swap_remove("partial");
        round(&native);
        // A person's message, without skills or a model.
        round(&json!({"key":"k2","at":5,"session":"s","computer":"c","provider":"p","account":"a","human":true}));
    }

    #[test]
    fn a_body_its_columns_dont_match_is_kept_whole() {
        // Fields that aren't the columns' strings, a real zero where a column is empty, and
        // skills written as null: each stays as it was.
        for body in [
            json!({"key":"k","at":1,"session":"s","computer":"c","provider":"p","title":7,"bot":0,"skills":null}),
            json!({"key":"k","at":1.5,"session":"s","computer":"c","provider":"p"}),
        ] {
            let text = serde_json::to_string(&body).unwrap();
            let mirror = Mirror::of(&body);
            assert_eq!(full(&slim(&text, &mirror), &mirror), text);
        }
        // A whole body (written before #5574) rebuilds to itself.
        let body = json!({"key":"k","at":0,"session":"s","computer":"c","provider":"p","tokens":{"input":0}});
        let text = serde_json::to_string(&body).unwrap();
        assert_eq!(full(&text, &Mirror::of(&body)), text);
    }
}
