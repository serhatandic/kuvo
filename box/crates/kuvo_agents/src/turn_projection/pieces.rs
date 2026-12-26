//! A step is billed and replayed by its original ID. A message can divide its
//! display between two rows, even in the middle of one anonymous text block.
use super::*;

/// The first piece starts at (0, 0). Each following piece stores its start
/// in the original step, which also bounds the preceding piece. UTF-8 bytes
/// are independent of how the adapter groups the replayed deltas.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Start {
    pub step: String,
    pub part: usize,
    pub byte: usize,
}

#[derive(Default)]
pub(super) struct Pieces(BTreeMap<String, Vec<(String, Start)>>);

impl Pieces {
    pub fn from_saved(rows: &BTreeMap<String, Value>) -> Self {
        let mut pieces = Self::default();
        for (id, row) in rows {
            let source = &row["metadata"]["kuvo"]["splitFrom"];
            if source.is_null() { continue }
            let Ok(start) = serde_json::from_value::<Start>(source.clone()) else { continue };
            if row["type"] == "assistant" && id != &start.step
                && rows.get(&start.step).is_some_and(|first| first["type"] == "assistant")
            {
                pieces.0.entry(start.step.clone()).or_default().push((id.clone(), start));
            }
        }
        for cuts in pieces.0.values_mut() {
            cuts.sort_by_key(|(_, at)| (at.part, at.byte));
        }
        pieces
    }

    pub fn divided(&self, step: &str) -> bool {
        self.0.contains_key(step)
    }

    /// Partition the fresh output *before* merging it with each saved
    /// piece. A short replay has no say about an unreached suffix.
    pub fn project(&self, mut row: Value) -> Vec<Value> {
        let Some(cuts) = row["id"].as_str().and_then(|id| self.0.get(id)) else { return vec![row] };
        let mut rows = Vec::with_capacity(cuts.len() + 1);
        // Cut from the end so every coordinate stays in source space.
        for (id, at) in cuts.iter().rev() {
            let Some(parts) = row["content"].as_array_mut() else { break };
            let Some(tail) = split(parts, at.part, at.byte) else { continue };
            let mut piece = json!({
                "type":"assistant", "id":id, "agent":row["agent"], "model":row["model"],
                "time":row["time"], "metadata":{"kuvo":{"splitFrom":at}}, "content":tail,
            });
            for key in ["finish", "error"] {
                if let Some(value) = row.get(key) {
                    piece[key] = value.clone();
                }
            }
            rows.push(piece);
        }
        rows.push(row);
        rows.reverse();
        rows
    }
}

/// Use the same cut on the saved and incoming contents. No tail yet
/// if this replay has not reached this part or this byte in the part.
pub(super) fn split(parts: &mut Vec<Value>, part: usize, byte: usize) -> Option<Vec<Value>> {
    if byte == 0 {
        return (part <= parts.len()).then(|| parts.split_off(part));
    }
    let current = parts.get_mut(part)?;
    let text = current["text"].as_str()?;
    let mut after = current.clone();
    after["text"] = json!(text.get(byte..)?);
    current["text"] = json!(text[..byte].trim_end());
    let mut tail = parts.split_off(part + 1);
    tail.insert(0, after);
    Some(tail)
}
