//! The text a reader already has from live events. Its short names are only
//! hints for the encoder. The reader still checks the entire original page.

use std::collections::HashMap;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{MOST, Missing};
use crate::keys::{decode, encode};

// At most 3,840 bytes of base64url on the existing GET. Older boxes ignore it.
const LIMIT: usize = 360;
const MIN: usize = 24;
const BYTES: usize = 8 * 1024 * 1024;
type Name = [u8; 8];

fn name(text: &str) -> Name {
    let digest = Sha256::digest(text.as_bytes());
    std::array::from_fn(|i| digest[i])
}

fn tool_name(tool: &Value) -> Name {
    // Separate blocks from text which happens to contain the same JSON.
    let mut digest = Sha256::new();
    digest.update([0xff]);
    digest.update(tool.to_string());
    let digest = digest.finalize();
    std::array::from_fn(|i| digest[i])
}

#[derive(Default)]
pub struct Words {
    slots: HashMap<Name, usize>,
    entries: Vec<(usize, Value)>,
    bytes: usize,
}

impl Words {
    fn insert(&mut self, key: Name, bytes: usize, value: Value) {
        if self.entries.len() < LIMIT
            && self.bytes + bytes <= BYTES
            && let std::collections::hash_map::Entry::Vacant(slot) = self.slots.entry(key)
        {
            slot.insert(self.entries.len());
            self.bytes += bytes;
            self.entries.push((bytes, value));
        }
    }

    fn add(&mut self, text: &str) {
        if text.len() >= MIN && self.bytes + text.len() <= BYTES && self.entries.len() < LIMIT {
            self.insert(name(text), text.len(), text.into());
        }
    }

    fn collect(&mut self, value: &Value) {
        match value {
            Value::String(text) if text.len() >= 128 => self.add(text),
            Value::Object(fields) => fields.values().for_each(|field| self.collect(field)),
            Value::Array(items) => items.iter().for_each(|item| self.collect(item)),
            _ => {}
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn hint(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut bytes = vec![0; self.slots.len() * 8];
        for (name, &at) in &self.slots {
            bytes[at * 8..][..8].copy_from_slice(name);
        }
        Some(encode(&bytes))
    }

    pub(super) fn recover(&self, data: &mut Value) -> Result<(), Missing> {
        if self.is_empty() {
            return Err(Missing);
        }
        if let Some(packed) = data.as_str() {
            use std::io::Read;
            let bytes = decode(packed).ok_or(Missing)?;
            let mut rows = Vec::new();
            flate2::read::DeflateDecoder::new(bytes.as_slice())
                .take(MOST as u64 + 1)
                .read_to_end(&mut rows)
                .map_err(|_| Missing)?;
            if rows.len() > MOST {
                return Err(Missing);
            }
            *data = serde_json::from_slice(&rows).map_err(|_| Missing)?;
        }
        let mut left = MOST;
        visit(data, &mut |field| {
            if let Some(fields) = field.as_object().filter(|fields| fields.len() == 1)
                && let Some(slot) = fields.get("$heard").and_then(Value::as_u64)
            {
                let (bytes, value) = self.entries.get(usize::try_from(slot).map_err(|_| Missing)?).ok_or(Missing)?;
                left = left.checked_sub(*bytes).ok_or(Missing)?;
                *field = value.clone();
                return Ok(true);
            }
            Ok(false)
        })
    }
}

/// A paired app lacks the compression of sessionFollow. Once the words are
/// gone, a long page can still carry hundreds of similar times and marks.
pub fn reuse_for_app(answer: &mut Value, hint: &str) {
    use std::io::Write;
    reuse(answer, hint);
    if answer["heard"] != true {
        return;
    }
    let rows = answer["data"].to_string();
    if !(8192..=MOST).contains(&rows.len()) {
        return;
    }
    let mut out = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    if let Ok(bytes) = out.write_all(rows.as_bytes()).and_then(|_| out.finish())
        && bytes.len() * 4 < rows.len() * 3
    {
        answer["data"] = encode(&bytes).into();
    }
}

/// Apply after the ordinary row and block delta, before sending. Only a
/// reader naming its strings can receive references in an assistant row.
pub fn reuse(answer: &mut Value, hint: &str) {
    if hint.is_empty() || hint.len() > LIMIT * 8 * 4 / 3 || !answer["page"].is_string() {
        return;
    }
    let Some(bytes) = decode(hint).filter(|b| b.len() % 8 == 0) else { return };
    let slots: HashMap<&[u8], usize> = bytes.chunks_exact(8).enumerate().map(|(i, key)| (key, i)).collect();
    let mut used = false;
    let _ = visit(&mut answer["data"], &mut |field| {
        let key = match field {
            Value::String(text) if text.len() >= MIN => name(text),
            Value::Object(fields) if fields.get("type").and_then(Value::as_str) == Some("tool") => tool_name(field),
            _ => return Ok(false),
        };
        if let Some(index) = slots.get(key.as_slice()) {
            *field = json!({"$heard": index});
            used = true;
            return Ok(true);
        }
        Ok(false)
    });
    if used {
        answer["heard"] = true.into();
    }
}

// Visit whole tools first. A successful replacement is final, even if the
// tool itself contains user JSON with a field spelled like a reference.
fn visit(data: &mut Value, f: &mut impl FnMut(&mut Value) -> Result<bool, Missing>) -> Result<(), Missing> {
    fn walk(value: &mut Value, f: &mut impl FnMut(&mut Value) -> Result<bool, Missing>) -> Result<(), Missing> {
        if f(value)? {
            return Ok(());
        }
        match value {
            Value::Object(fields) => fields.values_mut().try_for_each(|field| walk(field, f)),
            Value::Array(items) => items.iter_mut().try_for_each(|item| walk(item, f)),
            _ => Ok(()),
        }
    }
    for item in data.as_array_mut().ok_or(Missing)? {
        let row = if item["of"].is_u64() { &mut item["row"] } else { item };
        if row["type"] == "assistant"
            && let Some(content) = row.get_mut("content")
        {
            walk(content, f)?;
        }
    }
    Ok(())
}

/// Words that passed through a live feed since the turn started. The same
/// reader sits on the app's line and on its resident's upstream subscription.
/// It is only a source of exact matches, never the authority for a row.
#[derive(Default)]
pub struct Turn {
    words: Words,
    text: String,
    calls: HashMap<(String, String), (usize, Value)>,
    running: usize,
    tools: Vec<(usize, Value)>,
    completed: usize,
}

impl Turn {
    fn tool(&mut self, kind: &str, data: &Value) -> Option<()> {
        let key = (data["assistantMessageID"].as_str()?.to_owned(), data["id"].as_str()?.to_owned());
        let (size, mut shown) = self.calls.remove(&key).unwrap_or_default();
        self.running -= size;
        match kind {
            "session.tool.input.started" => shown = json!({"status":"streaming","input":""}),
            "session.tool.input.delta" => {
                let Value::String(input) = shown.get_mut("input")? else { return None };
                input.push_str(data["delta"].as_str()?);
            }
            "session.tool.input.ended" => shown = json!({"status":"streaming","input":data["text"]}),
            "session.tool.progress" => {
                let mut next = json!({"metadata":data["metadata"]});
                restore_tool(&mut next, &shown, data)?;
                if !shown.is_object() {
                    shown = json!({});
                }
                shown["metadata"] = next["metadata"].take();
            }
            "session.tool.called" | "session.tool.success" | "session.tool.failed" => {
                let Some(mut tool) = data.get("tool").cloned() else {
                    // A fast writer may already have moved past the step
                    // when asked for its label. The ordinary event still
                    // carries the input and the result in full.
                    for field in ["input", "content", "metadata", "error"] {
                        self.words.collect(&data[field]);
                    }
                    return None;
                };
                let state = tool.get_mut("state")?;
                if restore_tool(state, &shown, data).is_none() {
                    self.words.collect(&tool);
                    return None;
                }
                if kind != "session.tool.called" {
                    // Keep large fields independently so a late label or
                    // changed timestamp doesn't cause a repeated result.
                    self.words.collect(&tool);
                    let size = super::length(&tool);
                    if self.tools.len() < LIMIT && self.completed + size <= BYTES {
                        self.tools.push((size, tool));
                        self.completed += size;
                    }
                    return Some(());
                }
                shown = state.take();
            }
            _ => return None,
        }
        let size = match &shown["input"] {
            Value::String(input) if shown["status"] == "streaming" => input.len(),
            _ => super::length(&shown),
        } + key.0.len()
            + key.1.len();
        if self.calls.len() < LIMIT && self.running + size <= BYTES {
            self.running += size;
            self.calls.insert(key, (size, shown));
        }
        Some(())
    }

    /// End hands the next page read a bounded set of candidates. Give
    /// priority to long strings if the whole turn won't fit.
    pub fn event(&mut self, event: &Value) -> Option<Words> {
        let data = &event["data"];
        match event["type"].as_str()? {
            "session.execution.started" => *self = Self::default(),
            "session.text.started" | "session.reasoning.started" => self.text.clear(),
            "session.text.delta" | "session.reasoning.delta" => {
                let delta = data["delta"].as_str()?;
                if self.text.len() + delta.len() <= BYTES {
                    self.text.push_str(delta);
                }
            }
            "session.text.ended" | "session.reasoning.ended" => {
                self.words.add(data["text"].as_str().unwrap_or(&self.text));
                self.text.clear();
            }
            kind if kind.starts_with("session.tool.") => {
                self.tool(kind, data);
            }
            "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted"
            | "session.idle" => {
                let mut turn = std::mem::take(self);
                for (size, tool) in turn.tools {
                    turn.words.insert(tool_name(&tool), size, tool);
                }
                if !turn.words.is_empty() {
                    return Some(turn.words);
                }
            }
            _ => {}
        }
        None
    }
}

pub fn checked(value: &Value, mark: &Value) -> bool {
    mark.as_str().is_some_and(|expected| crate::keys::encode(&crate::json::digest(value)) == expected)
}

/// Reuse only the bytes the writer checked. A mismatch leaves the displayed
/// step intact and asks for its page, just like a missing step.
pub fn restore_tool(next: &mut Value, shown: &Value, data: &Value) -> Option<()> {
    if let Some(mark) = data.get("inputCheck") {
        let input = shown.get("input")?;
        let input =
            if shown["status"] == "streaming" { serde_json::from_str(input.as_str()?).ok()? } else { input.clone() };
        checked(&input, mark).then_some(())?;
        // The stream omits input with swap_remove. Put it back after
        // status in the original field order so a page can name the
        // entire block, including the label and times, byte for byte.
        let state = next.as_object_mut()?;
        let moved = state.keys().nth(1).cloned();
        state.insert("input".into(), input);
        if let Some(key) = moved {
            let value = state.swap_remove(&key)?;
            state.insert(key, value);
        }
    }
    if let Some(append) = data.get("output") {
        let previous = shown["metadata"]["output"].as_str()?;
        let at = usize::try_from(append["at"].as_u64()?).ok()?;
        let prefix = previous.get(..at)?;
        checked(&Value::String(prefix.to_owned()), &append["check"]).then_some(())?;
        let output = prefix.to_owned() + append["delta"].as_str()?;
        if append["result"] == true {
            next.get_mut("content")?.get_mut(0)?.as_object_mut()?.insert("text".into(), output.into());
        } else {
            next.get_mut("metadata")?.as_object_mut()?.insert("output".into(), output.into());
        }
    }
    if let Some(parts) = data.get("outputParts") {
        let output = next["metadata"].get("output")?.clone();
        for index in parts.as_array()? {
            let index = usize::try_from(index.as_u64()?).ok()?;
            next["content"].get_mut(index)?.as_object_mut()?.insert("text".into(), output.clone());
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::{Given, whole, whole_with};

    #[test]
    fn a_fast_agent_can_finish_before_its_tool_is_worded() {
        // The writer was already past this step. Even its ordinary
        // completion event told the reader the full command output.
        let mut turn = Turn::default();
        let output = "command output ".repeat(1_000);
        let result = json!([{"type":"text","text":output}]);
        turn.event(&json!({"type":"session.tool.success","data":{
            "assistantMessageID":"row","id":"fast","content":result
        }}));
        let words = turn.event(&json!({"type":"session.execution.succeeded"})).unwrap();
        let mut answer = json!({"data":[{"id":"row","type":"assistant","content":[
            {"type":"tool","id":"fast","title":"Ran tests","state":{"content":result}}
        ]}]});
        let original = answer.clone();
        Given::default().answer(&mut answer, "session", "");
        reuse(&mut answer, &words.hint().unwrap());
        assert!(answer.to_string().len() < 500);
        whole_with(&mut answer, None, &words).unwrap();
        assert_eq!(answer, original);
    }

    #[test]
    fn interleaved_commands_reuse_whole_tools_or_only_the_unchanged_result() {
        let mut turn = Turn::default();
        let mut content = Vec::new();
        for id in ["first", "second"] {
            let start = json!({"type":"tool","id":id,"state":{"status":"running","input":{"command":id}}});
            turn.event(&json!({"type":"session.tool.called","data":{"assistantMessageID":"row","id":id,"tool":start}}));
            turn.event(&json!({"type":"session.tool.progress","data":{"assistantMessageID":"row","id":id,
                "metadata":{"output":id.repeat(500)}}}));
        }
        for id in ["second", "first"] {
            let output = id.repeat(500);
            let check = |v: Value| encode(&crate::json::digest(&v));
            let end = json!({"type":"tool","id":id,"state":{"status":"completed","metadata":{"exit":0},"content":[{"type":"text"}]}});
            turn.event(&json!({"type":"session.tool.success","data":{"assistantMessageID":"row","id":id,
                "inputCheck":check(json!({"command":id})), "tool":end,
                "output":{"at":output.len(),"check":check(json!(output)),"delta":"!","result":true}}}));
            content.push(json!({"type":"tool","id":id,"state":{"status":"completed","input":{"command":id},
                "content":[{"type":"text","text":format!("{output}!")}],"metadata":{"exit":0}}}));
        }
        let words = turn.event(&json!({"type":"session.execution.succeeded"})).unwrap();
        assert!(turn.event(&json!({"type":"session.idle"})).is_none());
        content[1]["title"] = "Corrected label".into();
        let mut answer = json!({"data":[{"id":"row","type":"assistant","content":content}]});
        let original = answer.clone();
        Given::default().answer(&mut answer, "session", "");
        reuse(&mut answer, &words.hint().unwrap());
        let parts = &answer["data"][0]["content"];
        assert!(parts[0]["$heard"].is_number());
        assert_eq!(parts[1]["title"], "Corrected label");
        assert!(parts[1]["state"]["content"][0]["text"]["$heard"].is_number());
        whole_with(&mut answer, None, &words).unwrap();
        assert_eq!(answer, original);
    }

    #[test]
    fn long_direct_pages_pack_the_marks_and_still_check_the_whole_page() {
        let mut words = Words::default();
        let mut rows = vec![];
        for n in 0..2_000 {
            let text = format!("command {n} returned a long line");
            words.add(&text);
            rows.push(json!({"type":"assistant","id":n,"content":[{"type":"text","text":text}],"finish":"stop"}));
        }
        let hint = words.hint().unwrap();
        assert_eq!(hint.len(), 3840);
        let mut answer = json!({"data":rows});
        Given::default().answer(&mut answer, "session", "");
        reuse_for_app(&mut answer, &hint);
        assert!(answer["data"].is_string());
        assert!(answer.to_string().len() < 32_000);
        let mut damaged = answer.clone();
        damaged["data"] = "bad".into();
        assert_eq!(whole_with(&mut damaged, None, &words), Err(Missing));
        whole_with(&mut answer, None, &words).unwrap();
        assert_eq!(answer["data"], json!(rows));
    }

    #[test]
    fn the_page_verifies_even_when_a_result_is_shared_and_another_changed() {
        let long = "one two 🌱 ".repeat(1_000);
        let mut given = Given::default();
        let mut before = json!({"data":[{"type":"assistant","id":"row","content":[{"type":"text","text":"earlier"}]}]});
        given.answer(&mut before, "session", "");
        let page = whole(&mut before, None).unwrap().unwrap();
        let mut answer = before.clone();
        answer["data"][0]["finish"] = "stop".into();
        answer["data"][0]["content"].as_array_mut().unwrap().push(json!({
            "type":"tool", "state":{"metadata":{"output":long},"content":[{"text":long},{"text":"new ".repeat(45)}]}
        }));
        let original = answer.clone();
        given.answer(&mut answer, "session", &page.name);
        let legacy = answer.clone();
        for bad in ["", "?", "QQ", &"B".repeat(5000)] {
            reuse(&mut answer, bad);
            assert_eq!(answer, legacy);
        }
        let mut heard = Words::default();
        heard.add(&long);
        heard.add("other".repeat(100).as_str());
        reuse(&mut answer, &heard.hint().unwrap());
        assert!(answer.to_string().len() < 600);
        assert_eq!(whole(&mut answer.clone(), Some(&page)), Err(Missing));
        let mut wrong = answer.clone();
        wrong["data"][0]["row"]["content"][1]["state"]["metadata"]["output"]["$heard"] = 1.into();
        assert_eq!(whole_with(&mut wrong, Some(&page), &heard), Err(Missing));
        whole_with(&mut answer, Some(&page), &heard).unwrap();
        assert_eq!(answer, original);
        let mut legacy = legacy;
        whole(&mut legacy, Some(&page)).unwrap();
        assert_eq!(legacy, original);
    }
}
