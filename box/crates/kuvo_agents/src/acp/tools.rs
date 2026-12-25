//! An ACP agent's tool calls as the app knows them: their name and input, what a permission ask is
//! for, and what a call brought back.

use std::collections::{BTreeSet, HashMap};

use serde_json::{Map, Value, json};

use crate::{
    output_tail::{OUTPUT_LIMIT, last_chars},
    pictures::picture_data,
    session::ToolOutput,
    tool_relay::TOOL_SERVER_NAME,
};

/// Kuvo Code's own tools by name, each with the arguments it takes, once they're known. Until then
/// any name of the tool server's is taken as one of them, and a bare name as the agent's own.
#[derive(Clone, Debug, Default)]
pub(crate) struct KnownTools(Option<HashMap<String, BTreeSet<String>>>);

impl KnownTools {
    #[cfg(test)]
    pub fn of(tools: &[(&str, &[&str])]) -> Self {
        Self(Some(
            tools
                .iter()
                .map(|(name, args)| {
                    let args = args.iter().map(|arg| (*arg).to_owned()).collect();
                    ((*name).to_owned(), args)
                })
                .collect(),
        ))
    }

    /// Whether `name` is one of them: unknown (`None`) before they're listed.
    fn has(&self, name: &str) -> Option<bool> {
        self.0.as_ref().map(|tools| tools.contains_key(name))
    }

    /// The app's name for a call an agent names only by the tool's own name, when Kuvo Code has a
    /// tool by that name that takes these arguments (an agent's own tool can share its name).
    fn named(&self, name: &str, args: &Map<String, Value>) -> Option<String> {
        let known = self.0.as_ref()?.get(name)?;
        args.keys()
            .all(|key| known.contains(key))
            .then(|| format!("{TOOL_SERVER_NAME}_{name}"))
    }
}

/// A tool call as the agent last told it: its updates merged field by field.
pub(crate) type Call = Map<String, Value>;

/// Merges an update of a call into what was known of it (fields it leaves out or nulls stay).
pub(crate) fn merge(call: &mut Call, update: &Map<String, Value>) {
    for (key, value) in update {
        if !value.is_null() {
            call.insert(key.clone(), value.clone());
        }
    }
}

fn text<'a>(value: &'a Value) -> Option<&'a str> {
    value.as_str().filter(|text| !text.is_empty())
}

fn first<'a>(values: &[&'a Value]) -> Option<&'a Value> {
    values.iter().copied().find(|value| !value.is_null())
}

pub(crate) fn id(call: &Call) -> &str {
    call.get("toolCallId").and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn kind(call: &Call) -> &str {
    call.get("kind").and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn status(call: &Call) -> &str {
    call.get("status").and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn title(call: &Call) -> &str {
    call.get("title").and_then(Value::as_str).unwrap_or("")
}

fn raw(call: &Call) -> &Value {
    call.get("rawInput").unwrap_or(&Value::Null)
}

/// What Antigravity adds to every call's arguments for its own display (#5681): not the tool's,
/// and never handed to it.
const ANNOTATIONS: [&str; 2] = ["toolSummary", "toolAction"];

/// The call's arguments as the tool gets them: without Antigravity's own notes.
fn arguments(call: &Call) -> Value {
    match raw(call) {
        Value::Object(fields) => Value::Object(without_notes(fields)),
        raw => raw.clone(),
    }
}

/// `fields` without Antigravity's own notes.
pub(crate) fn without_notes(fields: &Map<String, Value>) -> Map<String, Value> {
    let mut fields = fields.clone();
    fields.retain(|key, _| !ANNOTATIONS.contains(&key.as_str()));
    fields
}

/// What Antigravity says a call does, in its own words.
fn summary(call: &Call) -> Option<Value> {
    text(&raw(call)["toolSummary"]).map(Value::from)
}

/// Antigravity asks its questions as a permission ask on a call named `interaction_…`.
pub(crate) fn is_question(call: &Call) -> bool {
    id(call).starts_with("interaction_")
}

/// The path a call is about, as it names it.
fn path(call: &Call) -> Option<Value> {
    let raw = raw(call);
    first(&[
        &call
            .get("locations")
            .and_then(|locations| locations.get(0))
            .map_or(Value::Null, |location| location["path"].clone()),
        &raw["path"],
        &raw["file_path"],
        &raw["filePath"],
    ])
    .cloned()
}

/// What `title` names in backticks, as an agent can name a command it runs.
fn backticked(title: &str) -> Option<&str> {
    let start = title.find('`')? + 1;
    let length = title[start..].find('`')?;
    (length > 0).then(|| &title[start..start + length])
}

fn command(call: &Call) -> Option<Value> {
    let raw = raw(call);
    if let Some(parts) = raw["command"].as_array() {
        let words: Vec<_> = parts
            .iter()
            .map(|part| part.as_str().unwrap_or(""))
            .collect();
        return Some(words.join(" ").into());
    }
    first(&[
        &raw["command"],
        &raw["CommandLine"],
        &raw["command_line"],
        &raw["commandLine"],
    ])
    .cloned()
}

fn with(raw: &Value, extra: impl IntoIterator<Item = (&'static str, Option<Value>)>) -> Value {
    let mut input = raw.as_object().cloned().unwrap_or_default();
    for (key, value) in extra {
        input.insert(key.into(), value.unwrap_or(Value::Null));
    }
    input.retain(|_, value| !value.is_null());
    Value::Object(input)
}

/// The app's name for a call, and its input.
pub(crate) fn kuvo_tool(call: &Call, known: &KnownTools) -> (String, Value) {
    let title = title(call);
    if is_question(call) {
        return (
            "question".into(),
            json!({"questions": [{"question": title}]}),
        );
    }
    let raw = &arguments(call);
    let described = Some(Value::from(title)).filter(|_| call.contains_key("title"));
    if calls_mcp_tool(call)
        && let Some(called) = called_mcp_tool(raw)
    {
        return called;
    }
    match kind(call) {
        "execute" => {
            let command = command(call)
                .or_else(|| backticked(title).map(Value::from))
                .or_else(|| described.clone());
            let description = Some(raw["description"].clone())
                .filter(|description| !description.is_null())
                .or_else(|| summary(call));
            return (
                "shell".into(),
                with(
                    &Value::Null,
                    [("command", command), ("description", description)],
                ),
            );
        }
        "read" => {
            let path = path(call);
            if let Some(name) = path.as_ref().and_then(Value::as_str).and_then(crate::skills::read_skill) {
                return ("skill".into(), json!({ "name": name, "path": path }));
            }
            return (
                "read".into(),
                with(raw, [("path", path), ("description", described)]),
            );
        }
        "edit" | "delete" | "move" => {
            return (
                "edit".into(),
                with(raw, [("path", path(call)), ("description", described)]),
            );
        }
        "search" => {
            let pattern = first(&[&raw["pattern"], &raw["query"]])
                .cloned()
                .or(described.clone());
            let fields = [
                ("pattern", pattern),
                ("path", path(call)),
                ("description", described),
            ];
            return ("grep".into(), with(raw, fields));
        }
        "fetch" => {
            let name = if raw["url"].is_null() {
                "websearch"
            } else {
                "webfetch"
            };
            let query = Some(raw["query"].clone())
                .filter(|query| !query.is_null())
                .or(described);
            return (
                name.into(),
                with(
                    &Value::Null,
                    [("url", Some(raw["url"].clone())), ("query", query)],
                ),
            );
        }
        // (OpenCode names its tool beside the kind: its subagents are `subagent`, with their task.)
        "think" => {
            return match call.get("name").and_then(Value::as_str) {
                Some(name) if !name.is_empty() && name != "think" => (name.into(), raw.clone()),
                _ => ("think".into(), json!({})),
            };
        }
        _ => {}
    }
    let own_words = || {
        let mut input = raw.clone();
        if let (Some(fields), Some(summary)) = (input.as_object_mut(), summary(call)) {
            fields.entry("description").or_insert(summary);
        }
        input
    };
    // Antigravity names an MCP tool with its server (`mcp_kuvo_queue_show`): another server's is
    // that server's, whatever its title or its arguments say.
    let named = call.get("name").and_then(Value::as_str);
    if let Some(name) = named
        && name.starts_with("mcp_")
        && server_prefixed(name, known).is_none()
    {
        return (name.to_owned(), own_words());
    }
    // One of Kuvo Code's, named with its server, or with server and tool in its input; its own
    // arguments where the agent wraps them in its call.
    let server = first(&[&raw["server"], &raw["server_name"], &raw["serverName"]]);
    let tool = first(&[&raw["tool"], &raw["tool_name"], &raw["toolName"]]).and_then(Value::as_str);
    let wrapped = first(&[
        &raw["arguments"],
        &raw["args"],
        &raw["input"],
        &raw["tool_input"],
        &raw["toolInput"],
    ]);
    let args = wrapped
        .filter(|value| value.is_object())
        .unwrap_or(raw)
        .clone();
    let plain = |name: &str| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || (name.starts_with("integration_") && b == b'-'))
    };
    if server.and_then(Value::as_str).is_some_and(|server| [TOOL_SERVER_NAME, kuvo_store::own_tools::OLD_SERVER].contains(&server))
        && let Some(tool) = tool.filter(|tool| plain(tool))
        && (tool.starts_with("integration_") || known.has(tool) != Some(false))
    {
        return (format!("{TOOL_SERVER_NAME}_{tool}"), args);
    }
    // (Antigravity names it beside its title too.)
    if let Some(name) = own_tool([Some(title), named, tool].into_iter().flatten(), known) {
        // (call_tool and integration_call have an `arguments` of their own: named by the agent,
        // their input is as it came, not what's in it.)
        let own = [kuvo_store::own_tools::CALL, "integration_call"].contains(&name.as_str());
        return (format!("{TOOL_SERVER_NAME}_{name}"), if own { raw.clone() } else { args });
    }
    // Antigravity names a tool only in its title ("Running show_widget").
    let titled = titled(title);
    if let Some(titled) = titled
        && let Some(raw) = raw.as_object()
        && let Some(own) = known.named(titled, raw)
    {
        return (own, Value::Object(raw.clone()));
    }
    // (Only a title that is one name, with Kuvo's server as it's spelled, can be one of Kuvo's:
    // `kuvo/show_widget`.)
    let spelled = unprefixed(title);
    let name = if spelled.starts_with(TOOL_SERVER_NAME) && !spelled.contains(char::is_whitespace) {
        plain_name(spelled)
    } else {
        others_name(titled.unwrap_or(title))
    };
    (name, own_words())
}

/// What Antigravity's `call_mcp_tool` runs, from its input: the MCP server's tool it names and that
/// tool's arguments. One of Kuvo Code's by the app's name, another server's by server and tool.
fn called_mcp_tool(input: &Value) -> Option<(String, Value)> {
    let (server, tool) = (text(&input["ServerName"])?, text(&input["ToolName"])?);
    let server = if renamed(server) == Some("") { TOOL_SERVER_NAME } else { server };
    let args = input.get("Arguments").filter(|args| args.is_object()).cloned().unwrap_or_else(|| json!({}));
    let own = [TOOL_SERVER_NAME, kuvo_store::own_tools::OLD_SERVER].contains(&server)
        && tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || (tool.starts_with("integration_") && b == b'-'));
    let name = if own { format!("{TOOL_SERVER_NAME}_{tool}") } else { others_name(&format!("{server}_{tool}")) };
    Some((name, args))
}

/// What follows Kuvo's server in `name` where Antigravity renamed it: `kuvo_` and exactly eight hex
/// digits (`kuvo_e012729c`). Its conversations share one process and each brings its own `kuvo`,
/// so it names every one after the first that way.
fn renamed(name: &str) -> Option<&str> {
    let (digits, rest) = name.strip_prefix(TOOL_SERVER_NAME)?.strip_prefix('_')?.split_at_checked(8)?;
    digits.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')).then_some(rest)
}

/// The name of a tool that isn't Kuvo Code's: never one that reads as Kuvo's, as a server named
/// `Kuvo`, or `kuvo_queue` with a tool `show`, would make.
fn others_name(text: &str) -> String {
    let name = plain_name(text);
    if kuvo_store::own_tools::tool(&name).is_some() { format!("mcp_{name}") } else { name }
}

/// The tool of Kuvo Code's that one of `texts` names with its server.
fn own_tool<'a>(texts: impl IntoIterator<Item = &'a str>, known: &KnownTools) -> Option<String> {
    texts
        .into_iter()
        .find_map(|text| server_prefixed(text, known))
        .filter(|name| name.starts_with("integration_") || known.has(name) != Some(false))
}

/// A call of an MCP server's tool as Antigravity's own record has it (a subagent's calls come only
/// from there): named and with the arguments as [`kuvo_tool`] gives the same call over ACP. `input`
/// is without its notes. `None` for a tool of its own, and for a call whose arguments can't be
/// read, which mustn't pass for one made without any.
pub(crate) fn recorded_mcp_call(name: &str, input: &Map<String, Value>) -> Option<(String, Value)> {
    if name == "call_mcp_tool" {
        return match input.get("Arguments") {
            None | Some(Value::Null | Value::Object(_)) => called_mcp_tool(&Value::Object(input.clone())),
            Some(_) => None,
        };
    }
    // (The record gives a tool's exact name: one without the server's is Antigravity's own.)
    let own = own_tool(name.starts_with("mcp_").then_some(name), &KnownTools::default())?;
    Some((format!("{TOOL_SERVER_NAME}_{own}"), Value::Object(input.clone())))
}

/// A name as the app takes a tool's: lower case, words joined by single underscores.
fn plain_name(text: &str) -> String {
    let mut name: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    while name.contains("__") {
        name = name.replace("__", "_");
    }
    let name = name.trim_matches('_');
    if name.is_empty() { "tool".into() } else { name.into() }
}

/// A tool of Kuvo Code's server named with it: `kuvo/show_widget`, `mcp__kuvo__…`, `mcp_kuvo_…`,
/// `Tool: kuvo.show_widget`, or with the server's old name (`kuvo-browser`) or Antigravity's
/// (`renamed`). "kuvo" is a common
/// word in paths (`Read kuvo/README`), so it names a tool that way only when it's one Kuvo has;
/// as `mcp__kuvo__…` always. (`Kuvo` is another server: a name it can be given.)
fn server_prefixed(text: &str, known: &KnownTools) -> Option<String> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    [kuvo_store::own_tools::OLD_SERVER, TOOL_SERVER_NAME].into_iter().find_map(|server| {
        text.match_indices(server).find_map(|(at, _)| {
            let before = &lower[..at];
            // (`mcp__kuvo__…`, or Antigravity's `mcp_kuvo_…`, `mcp_kuvo_e012729c_…`.)
            let antigravitys = before.ends_with("mcp_");
            let qualified = before.ends_with("mcp__") || antigravitys;
            let before = before
                .strip_suffix("mcp__")
                .or_else(|| before.strip_suffix("mcp_"))
                .unwrap_or(before);
            if !(before.is_empty() || before.ends_with([' ', ':', '\t'])) {
                return None;
            }
            let after = match renamed(&text[at..]) {
                Some(rest) if antigravitys && server == TOOL_SERVER_NAME && rest.starts_with('_') => text.len() - rest.len(),
                _ => at + server.len(),
            };
            let rest = &lower[after..];
            let rest = ["__", "/", ".", ":", "_"]
                .iter()
                .find_map(|sep| rest.strip_prefix(sep))?;
            let name = rest.trim_end();
            let valid = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || (name.starts_with("integration_") && b == b'-'));
            let named = server != TOOL_SERVER_NAME || qualified || known.has(name) == Some(true);
            (valid && named).then(|| name.into())
        })
    })
}

/// What a title says after "Running", "Tool:" or "Calling".
fn unprefixed(title: &str) -> &str {
    let title = title.trim();
    let lower = title.to_ascii_lowercase();
    ["running ", "tool:", "calling "]
        .iter()
        .find_map(|prefix| {
            lower
                .starts_with(prefix)
                .then(|| title[prefix.len()..].trim_start())
        })
        .unwrap_or(title)
}

/// A title that is only a tool's name, after "Running", "Tool:" or "Calling".
fn titled(title: &str) -> Option<&str> {
    let rest = unprefixed(title);
    let plain = !rest.is_empty()
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    plain.then_some(rest)
}

/// The kinds of access Kuvo Code knows an ask by.
const CLASSIFIED: [&str; 12] = [
    "shell",
    "edit",
    "write",
    "patch",
    "webfetch",
    "websearch",
    "read",
    "grep",
    "glob",
    "list",
    "external_directory",
    "think",
];

/// Antigravity's `call_mcp_tool`: it says it runs something, but it's for the tool it names. (A
/// call it names otherwise is of that tool, though its arguments are called the same.)
fn calls_mcp_tool(call: &Call) -> bool {
    raw(call)["ToolName"].is_string()
        && raw(call)["ServerName"].is_string()
        && call.get("name").and_then(text).is_none_or(|name| name == "call_mcp_tool")
}

/// What an ask is for: by the call's kind, else by its tool.
pub(crate) fn permission_action(call: &Call, name: &str) -> String {
    if calls_mcp_tool(call) {
        return name.into();
    }
    match kind(call) {
        "execute" => "shell",
        "edit" | "delete" | "move" => "edit",
        "fetch" => "webfetch",
        "read" | "search" => "read",
        _ => name,
    }
    .into()
}

/// Whether Kuvo Code knows the kind of access an ask is for.
pub(crate) fn classified(action: &str) -> bool {
    if let Some(tool) = kuvo_store::own_tools::tool(action) {
        return !tool.starts_with("integration_") || tool == "integration_list";
    }
    CLASSIFIED.contains(&action)
}

/// What an ask is about: a command, the paths, or what its input names.
pub(crate) fn resources(call: &Call) -> Vec<String> {
    let raw = raw(call);
    if kind(call) == "execute" && !calls_mcp_tool(call) {
        let command = command(call)
            .and_then(|value| value.as_str().map(str::to_owned))
            .or_else(|| backticked(title(call)).map(str::to_owned))
            .unwrap_or_else(|| text(&Value::from(title(call))).unwrap_or("*").to_owned());
        return vec![command];
    }
    let paths: Vec<String> = call
        .get("locations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|location| text(&location["path"]).map(str::to_owned))
        .collect();
    if !paths.is_empty() {
        return paths;
    }
    let named = first(&[&raw["path"], &raw["url"], &raw["file_path"]]).and_then(Value::as_str);
    vec![named.unwrap_or("*").to_owned()]
}

/// What was refused, in a few words for the agent.
pub(crate) fn refused_what(action: &str, resources: &[String]) -> String {
    let what = resources
        .iter()
        .filter(|resource| *resource != "*")
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    match (action, what.is_empty()) {
        ("shell", false) => format!("running `{what}`"),
        ("shell", true) => "running that command".into(),
        ("edit", false) => format!("editing {what}"),
        ("edit", true) => "editing files".into(),
        ("webfetch", false) => format!("opening {what}"),
        ("webfetch", true) => "opening that page".into(),
        ("read", false) => format!("reading {what}"),
        ("read", true) => "reading that".into(),
        (_, false) => format!("{action} on {what}"),
        (_, true) => format!("that ({action})"),
    }
}

/// A read Kuvo Code does for the agent (Antigravity's `client_view_file`), not its own
/// `view_file`; one named only by what the model says it does could be either.
pub(crate) fn client_read(call: &Call) -> bool {
    let named = format!(
        "{} {}",
        title(call),
        raw(call)["name"].as_str().unwrap_or("")
    )
    .to_ascii_lowercase();
    named.contains("client_view_file") || !named.contains("view_file")
}

/// A read that hasn't ended.
pub(crate) fn open_read(call: &Call) -> bool {
    kind(call) == "read" && !matches!(status(call), "completed" | "failed")
}

/// The file a read is of, as it names it.
pub(crate) fn read_path(call: &Call) -> Option<String> {
    let raw = raw(call);
    let location = call
        .get("locations")
        .and_then(|locations| locations.get(0))
        .map_or(&Value::Null, |location| &location["path"]);
    first(&[
        location,
        &raw["absolute_path"],
        &raw["path"],
        &raw["file_path"],
        &raw["filePath"],
    ])
    .and_then(text)
    .map(str::to_owned)
}

/// What content says in words.
pub(crate) fn content_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.into();
    }
    let value = match content["type"].as_str() {
        Some("text") => &content["text"],
        Some("resource_link") => {
            first(&[&content["name"], &content["uri"]]).unwrap_or(&Value::Null)
        }
        Some("resource") => &content["resource"]["text"],
        _ => &Value::Null,
    };
    value.as_str().unwrap_or("").into()
}

/// A picture content carries (one it sends, or a resource's blob).
pub(crate) fn content_picture(content: &Value) -> Option<ToolOutput> {
    match content["type"].as_str()? {
        "image" => picture_data(content["data"].as_str()?, content["mimeType"].as_str()?),
        "resource" => {
            let resource = &content["resource"];
            picture_data(resource["blob"].as_str()?, resource["mimeType"].as_str()?)
        }
        _ => None,
    }
}

/// What a call brought back: its words (the end of them), and pictures.
pub(crate) fn tool_output(call: &Call) -> (String, Vec<ToolOutput>) {
    let mut parts: Vec<String> = Vec::new();
    let mut pictures = Vec::new();
    for part in call
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if part["type"] != "content" {
            continue;
        }
        let content = &part["content"];
        if let Some(picture) = content_picture(content) {
            pictures.push(picture);
        } else if content["type"] == "resource_link" {
            let name = first(&[&content["name"], &content["title"]])
                .and_then(Value::as_str)
                .unwrap_or("Link");
            parts.push(format!("{name}: {}", content["uri"].as_str().unwrap_or("")));
        } else {
            parts.push(content_text(content));
        }
    }
    let raw = call.get("rawOutput").unwrap_or(&Value::Null);
    if parts.iter().all(String::is_empty) && !raw.is_null() {
        parts.clear();
        if let Some(text) = raw.as_str() {
            parts.push(text.into());
        } else {
            let keys = [
                "output_for_prompt",
                "combinedOutput",
                "combined_output",
                "output",
                "stdout",
                "content",
            ];
            if let Some(output) = keys.iter().find_map(|key| text(&raw[*key])) {
                parts.push(output.into());
            }
            for key in ["stderr", "error", "message"] {
                if let Some(said) = text(&raw[key])
                    && !parts.iter().any(|part| part == said)
                {
                    parts.push(said.into());
                }
            }
            if parts.is_empty() && raw.as_object().is_some_and(|raw| !raw.is_empty()) {
                parts.push(serde_json::to_string_pretty(raw).unwrap_or_default());
            }
        }
    }
    let text = parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (last_chars(&text, OUTPUT_LIMIT).to_owned(), pictures)
}

/// A text's first line, short.
pub(crate) fn first_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if line.chars().count() > 80 {
        format!("{}…", line.chars().take(79).collect::<String>())
    } else {
        line.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(value: Value) -> Call {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn names_each_kind_as_the_app_does() {
        let none = KnownTools::default();
        let shell =
            call(json!({"toolCallId":"1","kind":"execute","title":"Run `ls -la`","rawInput":{}}));
        assert_eq!(
            kuvo_tool(&shell, &none),
            ("shell".into(), json!({"command":"ls -la"}))
        );
        let argv = call(
            json!({"kind":"execute","rawInput":{"command":["git","status"],"description":"d"}}),
        );
        assert_eq!(
            kuvo_tool(&argv, &none).1,
            json!({"command":"git status","description":"d"})
        );
        let read = call(
            json!({"kind":"read","title":"Read a","locations":[{"path":"/a"}],"rawInput":{"limit":3}}),
        );
        assert_eq!(
            kuvo_tool(&read, &none),
            (
                "read".into(),
                json!({"limit":3,"path":"/a","description":"Read a"})
            )
        );
        let fetch = call(json!({"kind":"fetch","title":"cats","rawInput":{}}));
        assert_eq!(
            kuvo_tool(&fetch, &none),
            ("websearch".into(), json!({"query":"cats"}))
        );
        let question = call(json!({"toolCallId":"interaction_1","title":"Which?"}));
        assert_eq!(kuvo_tool(&question, &none).0, "question");
    }

    #[test]
    fn kuvo_tools_go_by_the_apps_name_with_their_own_arguments() {
        let none = KnownTools::default();
        // COMPAT(2027-03-11): (By the server's name now, or as older boxes and past steps name it.)
        // Goes when all supported peers, clients and rollback releases use the replacement.
        for server in ["kuvo", "kuvo-browser"] {
            let wrapped = call(
                json!({"kind":"other","title":"UseTool","rawInput":{"variant":"UseTool","server":server,"tool_name":"show_widget","tool_input":{"html":"<b>"}}}),
            );
            assert_eq!(
                kuvo_tool(&wrapped, &none),
                ("kuvo_show_widget".into(), json!({"html":"<b>"}))
            );
            let prefixed = call(
                json!({"kind":"other","title":format!("mcp__{server}__notify_user"),"rawInput":{"text":"hi"}}),
            );
            assert_eq!(
                kuvo_tool(&prefixed, &none),
                ("kuvo_notify_user".into(), json!({"text":"hi"}))
            );
        }
        let help = call(json!({"kind":"other","title":"Tool: kuvo.kuvo_help","rawInput":{"question":"?"}}));
        assert_eq!(kuvo_tool(&help, &KnownTools::of(&[("kuvo_help", &["question"])])).0, "kuvo_kuvo_help");
        // (A path with the word in it isn't one of Kuvo's tools.)
        let read = call(json!({"kind":"other","title":"Read kuvo/readme","rawInput":{}}));
        assert_ne!(kuvo_tool(&read, &none).0, "kuvo_readme");
        let known = KnownTools::of(&[("show_widget", &["html"])]);
        let titled =
            call(json!({"kind":"other","title":"Running show_widget","rawInput":{"html":"x"}}));
        assert_eq!(kuvo_tool(&titled, &known).0, "kuvo_show_widget");
        // (An agent's own tool by the same name, with other arguments, stays its own.)
        let own =
            call(json!({"kind":"other","title":"Running show_widget","rawInput":{"other":1}}));
        assert_eq!(kuvo_tool(&own, &known).0, "show_widget");
        let odd = call(json!({"kind":"other","title":"Do: Some Thing!"}));
        assert_eq!(kuvo_tool(&odd, &none).0, "do_some_thing");
    }

    // (#5681: Antigravity adds its own `toolSummary` to every call's arguments, which the tool
    // never gets; with it the box found no call of the conversation's like the one it served, and
    // refused its Work Queue and Vault tools. As `agy` 1.5.20 says a call of Kuvo's.)
    #[test]
    fn antigravitys_own_notes_are_not_a_tools_arguments() {
        let none = KnownTools::default();
        let queue = call(json!({"toolCallId":"toolu_1","name":"mcp_kuvo_queue_show","kind":"other",
            "title":"Run mcp_kuvo_queue_show","status":"in_progress",
            "rawInput":{"item":"#5","toolSummary":"Read queue item"}}));
        assert_eq!(kuvo_tool(&queue, &none), ("kuvo_queue_show".into(), json!({"item":"#5"})));
        let shell = call(json!({"kind":"execute","title":"sleep 1","rawInput":{
            "CommandLine":"sleep 1","WaitMsBeforeAsync":500,"toolSummary":"Wait a second","toolAction":"Waiting"}}));
        assert_eq!(kuvo_tool(&shell, &none).1, json!({"command":"sleep 1","description":"Wait a second"}));
        // (Or through its `call_mcp_tool`, which it says runs something.)
        let wrapped = call(json!({"toolCallId":"toolu_2","name":"call_mcp_tool","kind":"execute","title":"MCP Tool queue_add",
            "rawInput":{"Arguments":{"title":"Check"},"ServerName":"kuvo","ToolName":"queue_add"}}));
        assert_eq!(kuvo_tool(&wrapped, &none), ("kuvo_queue_add".into(), json!({"title":"Check"})));
        assert_eq!(permission_action(&wrapped, "kuvo_queue_add"), "kuvo_queue_add");
        assert_eq!(resources(&wrapped), ["*"]);
        let integration = call(json!({"kind":"execute","title":"MCP Tool","rawInput":{"Arguments":{},"ServerName":"kuvo","ToolName":"integration_mcp-x-com__whoami"}}));
        assert_eq!(kuvo_tool(&integration, &none).0, "kuvo_integration_mcp-x-com__whoami");
        let other = call(json!({"kind":"execute","title":"MCP Tool search","rawInput":{"Arguments":{"q":"x"},"ServerName":"GitHub","ToolName":"search"}}));
        assert_eq!(kuvo_tool(&other, &none), ("github_search".into(), json!({"q":"x"})));
        // (Its own tool keeps its words, as what it does.)
        let own = call(json!({"kind":"other","title":"Run browser_subagent","rawInput":{"Task":"look","toolSummary":"Look around"}}));
        assert_eq!(kuvo_tool(&own, &none).1, json!({"Task":"look","description":"Look around"}));
    }

    // (The box serves a call of Kuvo's by the name its step has: another server's must never read
    // as Kuvo's, however the server is named or what the call's title and arguments say.)
    #[test]
    fn another_servers_call_never_reads_as_kuvos() {
        let none = KnownTools::default();
        let kuvos = |value: Value| kuvo_store::own_tools::calls(&kuvo_tool(&call(value), &none).0, "queue_show");
        let item = json!({"item":"#5"});
        let wrapped = |server: &str, tool: &str| json!({"name":"call_mcp_tool","kind":"execute","title":format!("MCP Tool {tool}"),
            "rawInput":{"Arguments":item,"ServerName":server,"ToolName":tool}});
        assert!(kuvos(wrapped("kuvo", "queue_show")));
        for (server, tool) in [("other", "queue_show"), ("Kuvo", "queue_show"), ("-kuvo-", "queue_show"), ("kuvo_queue", "show"), ("kuvo labs", "queue_show")] {
            assert!(!kuvos(wrapped(server, tool)), "{server}'s {tool}");
        }
        // And such a server's name is reserved: it is never given to an agent, so its direct
        // `mcp_kuvo_…` name cannot be mistaken for Kuvo's own.
        assert!(kuvo_store::own_tools::reserved_server("kuvo_queue"));
        assert!(!kuvo_store::own_tools::reserved_server("other"));
        let named = |name: &str, raw: &Value| json!({"name":name,"kind":"other","title":format!("Run {name}"),"rawInput":raw});
        assert!(kuvos(named("mcp_kuvo_queue_show", &item)));
        for name in ["mcp_other_queue_show", "mcp_Kuvo_queue_show"] {
            assert!(!kuvos(named(name, &item)), "{name}");
        }
        // Arguments that name Kuvo's tool don't make the call that tool's.
        for raw in [
            json!({"ServerName":"kuvo","ToolName":"queue_show","Arguments":item}),
            json!({"server":"kuvo","tool":"queue_show","arguments":item}),
            json!({"tool":"mcp_kuvo_queue_show","arguments":item}),
        ] {
            assert!(!kuvos(named("mcp_other_run", &raw)), "{raw}");
        }
        // Nor does its title, and a title in words isn't a tool's name.
        assert!(!kuvos(json!({"name":"mcp_other_run","kind":"other","title":"mcp_kuvo_queue_show","rawInput":item})));
        // A bare title would match a legacy call without its server.
        assert!(!kuvos(json!({"name":"mcp_other_queue_show","kind":"other","title":"queue_show","rawInput":item})));
        assert!(!kuvos(json!({"kind":"other","title":"Kuvo queue show","rawInput":item})));
        // (One that only names it in its title, with its server, is Kuvo's.)
        for title in ["kuvo__queue_show", "kuvo/queue_show", "Tool: kuvo.queue_show", "Tool: kuvo/queue_show", "Running kuvo_queue_show"] {
            assert!(kuvos(json!({"kind":"other","title":title,"rawInput":item})), "{title}");
        }
        for title in ["Kuvo__queue_show", "other__queue_show", "other/queue_show", "Tool: other.queue_show"] {
            assert!(!kuvos(json!({"kind":"other","title":title,"rawInput":item})), "{title}");
        }
    }

    // Every Antigravity conversation after the first in its process has Kuvo's server under a name
    // of Antigravity's making. (Its steps were another server's, so each of its calls was refused.)
    #[test]
    fn antigravitys_name_for_kuvos_server_is_kuvos() {
        let none = KnownTools::default();
        let item = json!({"item":"#5"});
        let named = |name: &str| kuvo_tool(&call(json!({"name":name,"kind":"other","title":format!("Run {name}"),"rawInput":item})), &none).0;
        let wrapped = |server: &str| kuvo_tool(&call(json!({"name":"call_mcp_tool","kind":"execute","title":"MCP Tool queue_show",
            "rawInput":{"Arguments":item,"ServerName":server,"ToolName":"queue_show"}})), &none).0;
        for server in ["kuvo_e012729c", "kuvo_53316131"] {
            assert_eq!(named(&format!("mcp_{server}_queue_show")), "kuvo_queue_show");
            assert_eq!(wrapped(server), "kuvo_queue_show");
            let through = json!({"name":"group_chat_say","arguments":{"text":"Yes."}});
            let name = format!("mcp_{server}_call_tool");
            let said = call(json!({"name":name,"kind":"other","title":format!("Run {name}"),"rawInput":through}));
            assert_eq!(kuvo_tool(&said, &none), ("kuvo_call_tool".into(), through.clone()));
            assert_eq!(recorded_mcp_call(&name, through.as_object().unwrap()), Some(("kuvo_call_tool".into(), through)));
        }
        // Only what Antigravity makes of it.
        for server in ["kuvo_e012729", "kuvo_e012729cc", "kuvo_E012729C", "kuvo_queue_xx", "Kuvo_e012729c", "other_e012729c", "kuvo-e012729c"] {
            for name in [named(&format!("mcp_{server}_queue_show")), wrapped(server)] {
                assert!(!kuvo_store::own_tools::calls(&name, "queue_show"), "{server}: {name}");
            }
        }
        assert!(!kuvo_store::own_tools::calls(&named("mcp__kuvo_e012729c__queue_show"), "queue_show"));
    }

    /// call_tool's and integration_call's own `arguments` is one of their fields, not a wrapper of
    /// them: by name or through call_mcp_tool, their whole input stays.
    #[test]
    fn a_tool_whose_field_is_arguments_keeps_its_input() {
        let none = KnownTools::default();
        let through = json!({"name":"queue_labels","arguments":{"queue":"mine"}});
        let named = call(json!({"toolCallId":"toolu_3","name":"mcp_kuvo_call_tool","kind":"other","title":"Run mcp_kuvo_call_tool",
            "rawInput":{"name":"queue_labels","arguments":{"queue":"mine"},"toolSummary":"Find the labels"}}));
        assert_eq!(kuvo_tool(&named, &none), ("kuvo_call_tool".into(), through.clone()));
        let wrapped = call(json!({"name":"call_mcp_tool","kind":"execute","title":"MCP Tool call_tool",
            "rawInput":{"Arguments":through,"ServerName":"kuvo","ToolName":"call_tool"}}));
        assert_eq!(kuvo_tool(&wrapped, &none), ("kuvo_call_tool".into(), through));
        let integration = json!({"integration":"docs","tool":"read","arguments":{}});
        let named = call(json!({"name":"mcp_kuvo_integration_call","kind":"other","title":"Run mcp_kuvo_integration_call","rawInput":integration}));
        assert_eq!(kuvo_tool(&named, &none), ("kuvo_integration_call".into(), integration));
    }

    #[test]
    fn asks_say_what_they_are_for() {
        let shell = call(json!({"kind":"execute","title":"Run `rm -rf x`"}));
        assert_eq!(permission_action(&shell, "shell"), "shell");
        assert_eq!(resources(&shell), ["rm -rf x"]);
        let edit = call(json!({"kind":"edit","locations":[{"path":"/a"},{"path":"/b"}]}));
        assert_eq!(resources(&edit), ["/a", "/b"]);
        assert_eq!(refused_what("edit", &resources(&edit)), "editing /a, /b");
        assert_eq!(refused_what("shell", &["*".into()]), "running that command");
        assert!(classified("kuvo_show_widget") && classified("kuvo-browser_show_widget") && !classified("mystery"));
    }

    #[test]
    fn output_is_words_pictures_or_what_it_ran_said() {
        let said = call(json!({"content":[
            {"type":"content","content":{"type":"text","text":"one"}},
            {"type":"content","content":{"type":"image","data":"AAAA","mimeType":"image/png"}},
            {"type":"content","content":{"type":"resource_link","name":"Doc","uri":"file:///d"}},
            {"type":"terminal","terminalId":"t"}]}));
        let (text, pictures) = tool_output(&said);
        assert_eq!(text, "one\nDoc: file:///d");
        assert_eq!(pictures.len(), 1);
        let ran = call(json!({"rawOutput":{"stdout":"out","stderr":"err","exit_code":1}}));
        assert_eq!(tool_output(&ran).0, "out\nerr");
        let long = call(json!({"rawOutput":"é".repeat(OUTPUT_LIMIT) + "😀"}));
        let kept = tool_output(&long).0;
        assert_eq!(kept.chars().count(), OUTPUT_LIMIT);
        assert!(kept.ends_with("é😀"));
    }

    #[test]
    fn reads_kuvo_code_does_and_the_agents_own() {
        assert!(client_read(&call(json!({"title":"client_view_file"}))));
        assert!(!client_read(&call(json!({"title":"view_file"}))));
        assert!(client_read(&call(json!({"title":"Reading a.txt"}))));
        assert_eq!(
            first_line(&format!("\n  {}\nmore", "x".repeat(90)))
                .chars()
                .count(),
            80
        );
    }
}
