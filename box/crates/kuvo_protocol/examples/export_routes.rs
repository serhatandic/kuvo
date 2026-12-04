//! Publish the build's effective route schema, not a second description of it.
use std::{fs, io, path::Path};

fn write(path: &Path, data: &str) -> io::Result<()> {
    fs::create_dir_all(path.parent().expect("output directory"))?;
    let temporary = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&temporary, data)?;
    fs::rename(temporary, path)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::args_os().nth(1).ok_or("give the checkout root")?;
    let protocol = Path::new(&root).join("protocol");
    let answers = include_str!(concat!(env!("OUT_DIR"), "/answers.json"));
    write(&protocol.join("vectors/routes/shapes/answers.json"), answers)?;
    write(
        &protocol.join("vectors/routes/features.json"),
        include_str!(concat!(env!("OUT_DIR"), "/feature-vector.json")),
    )?;
    let schema: serde_json::Value = serde_json::from_str(answers)?;
    let docs: serde_json::Value = serde_json::from_str(include_str!("../schema/route-docs.json"))?;
    let mut areas = std::collections::BTreeMap::<String, Vec<&serde_json::Value>>::new();
    for route in schema["routes"].as_array().ok_or("routes array missing")? {
        let name = route["route"].as_str().ok_or("route name missing")?;
        let area = docs["routes"][name]["area"].as_str()
            .or_else(|| name.split_once(' ').and_then(|(_, path)| path.strip_prefix("kuvo/"))
                .and_then(|path| path.split('/').next()))
            .unwrap_or("other");
        areas.entry(area.to_owned()).or_default().push(route);
    }
    let mut markdown = String::from("# Routes\n\nGenerated from the Rust protocol schema. A field ending in `?` may be omitted. See [PROTOCOL.md](PROTOCOL.md) for wire rules.\n");
    for (area, routes) in areas {
        use std::fmt::Write;
        writeln!(markdown, "\n## {area}\n")?;
        if let Some(description) = docs["areas"][&area].as_str().filter(|text| !text.is_empty()) {
            writeln!(markdown, "{description}\n")?;
        }
        for route in routes {
            let name = route["route"].as_str().ok_or("route name missing")?;
            let feature = route["feature"].as_str().ok_or("route feature missing")?;
            write!(markdown, "- `{name}` · `{feature}`")?;
            if let Some(description) = docs["routes"][name]["description"].as_str() {
                write!(markdown, ": {description}")?;
            }
            markdown.push_str("\n  ");
            if let Some(body) = route.get("body") {
                write!(markdown, "takes `{}`; ", brief(body))?;
            }
            let answers = route["answers"].as_object().ok_or("route answers missing")?;
            let mut answers: Vec<_> = answers.iter().collect();
            answers.sort_by_key(|(code, _)| code.parse::<u16>().unwrap_or_default());
            let summaries = answers.into_iter().map(|(code, shape)| format!("{code} `{}`", brief(shape))).collect::<Vec<_>>();
            writeln!(markdown, "{}", summaries.join("; "))?;
        }
    }
    write(&protocol.join("ROUTES.md"), &markdown)?;
    Ok(())
}

/// Compact shape summaries for the human reference. JSON vectors retain
/// every nested field and literal; this view lists the outer fields.
fn brief(shape: &serde_json::Value) -> String {
    if let Some(primitive) = shape.as_str() {
        return primitive.to_owned();
    }
    if let Some(fields) = shape["object"].as_object() {
        return format!("{{{}}}", fields.keys().cloned().collect::<Vec<_>>().join(", "));
    }
    if let Some(choices) = shape["oneOf"].as_array() {
        if choices.iter().all(|choice| choice.get("literal").is_some()) {
            return "enum".into();
        }
        return choices.iter().map(brief).collect::<Vec<_>>().join(" | ");
    }
    if let Some(child) = shape.get("list") { return format!("[{}]", brief(child)); }
    if let Some(child) = shape.get("map") { return format!("map<{}>", brief(child)); }
    if let Some(literal) = shape.get("literal") { return literal.to_string(); }
    "unknown".into()
}
