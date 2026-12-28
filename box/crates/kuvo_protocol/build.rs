use std::env;
use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::{Deserialize, Serialize};

mod app_settings;
mod at_computer;
mod bell_notices;
mod reply_fields;
mod worded_facts;
mod bot_import;
mod bot_memory;
mod file_previews;
mod message_files;
mod model_look;
mod finished_pages;
mod free_model;
mod generate;
mod installed_app;
mod pins;
mod project_place;
mod project_removal;
mod project_starts;
mod project_remote;
mod remove_kuvo;
mod conversation_find;
mod search_names;
mod rehome_import;
mod queue_edit;
mod queue_preferences;
mod queue_words;
mod rental_export;
mod group_chats;
mod session_prs;
mod marketplace_fleet;
mod marketplace_look;
mod vault_backup;
mod vault_import;
mod vault_ssh;
mod vault_display;
mod vault_page;
mod setup_update;
mod skill_chat;
mod skill_import;
mod stale_lines;
#[allow(dead_code)] // The generated table uses the borrowed forms in the library.
#[path = "src/shape.rs"]
mod shape;

use shape::{Child, Compound, Literal, Shape};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Answers {
    error: Shape,
    passed_on: Vec<String>,
    routes: Vec<Route>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Route {
    route: String,
    feature: String,
    answers: std::collections::BTreeMap<u16, Shape>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<Shape>,
}

fn read(path: &Path, export: bool) -> io::Result<String> {
    println!("cargo:rerun-if-changed={}", path.display());
    fs::read_to_string(path).map_err(|error| {
        let hint = if export && error.kind() == io::ErrorKind::NotFound {
            " Run scripts/route-shapes.sh or scripts/build-built.sh from the repository root."
        } else {
            ""
        };
        io::Error::new(error.kind(), format!("{}: {error}.{hint}", path.display()))
    })
}

fn json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, Box<dyn Error>> {
    let text = read(path, true)?;
    serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()).into())
}

// The TypeScript implementation is frozen. New Rust capabilities still need
// to be represented in the typed info route, without editing its exported
// vectors. Other route shapes continue to come from the shared export.
fn extend_info(answers: &mut Answers, features: &[String]) -> Result<(), Box<dyn Error>> {
    let mismatch = || "The exported kuvo/info features shape has changed";
    let info = answers.routes.iter_mut().find(|route| route.route == "GET kuvo/info")
        .ok_or_else(mismatch)?;
    let Some(Shape::Compound(Compound::OneOf(variants))) = info.answers.get_mut(&200) else {
        return Err(mismatch().into());
    };
    for variant in variants.to_mut() {
        let Some(variant) = variant.owned_mut() else { return Err(mismatch().into()) };
        let Shape::Compound(Compound::Object(fields)) = variant else { return Err(mismatch().into()) };
        let field = fields.0.to_mut().iter_mut().find(|field| field.name == "features").ok_or_else(mismatch)?;
        let Child::Owned(list) = &mut field.shape else { return Err(mismatch().into()) };
        let Shape::Compound(Compound::List(Child::Owned(items))) = list.as_mut() else { return Err(mismatch().into()) };
        let Shape::Compound(Compound::OneOf(literals)) = items.as_mut() else { return Err(mismatch().into()) };
        literals.to_mut().extend(features.iter().map(|name| Child::Owned(Box::new(
            Shape::Compound(Compound::Literal(Literal::String(name.clone().into())))
        ))));
    }
    Ok(())
}

// The fresh setup's primary bot: optional on the frozen reference and older residents.
fn extend_primary_bot(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for name in ["GET kuvo/bots", "GET kuvo/bots/events"] {
        let route = answers.routes.iter_mut().find(|route| route.route == name)
            .ok_or("The exported bots route has changed")?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200)
            else { return Err("The exported bots shape has changed".into()); };
        fields.0.to_mut().push(shape::Field {
            name: "primaryBot".into(), optional: true, shape: serde_json::from_str(r#""string""#)?,
        });
        fields.0.to_mut().push(shape::Field {
            name: "primaryOnboardingDone".into(), optional: true, shape: serde_json::from_str(r#""bool""#)?,
        });
        fields.0.to_mut().push(shape::Field {
            name: "primaryComing".into(), optional: true, shape: serde_json::from_str(r#"{"literal":true}"#)?,
        });
        // What a client draws around Chief's conversation: the sign-in in its composer's place
        // (before any coding agent is), the free model he can start on instead, and what his first
        // answer waits for.
        fields.0.to_mut().push(shape::Field {
            name: "primaryGuide".into(), optional: true, shape: serde_json::from_str(r#"{"object":{
                "signIn?":{"object":{"words":"string","agents":{"list":{"object":{"account":"string","name":"string"}}},"more":"string","computer?":"string"}},
                "free?":{"object":{"state":{"oneOf":[{"literal":"offered"},{"literal":"coming"},{"literal":"failed"},{"literal":"learns"},{"literal":"none"},{"literal":"given"}]},"words?":"string","now?":"string","label?":"string","model?":"string"}},
                "comes?":{"object":{"name":"string","words":"string"}}
            }}"#)?,
        });
    }
    Ok(())
}

// Counts describe the full matching selection before the cursor; absent if a
// computer is away or an older computer cannot supply an exact count.
fn extend_outputs(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    for name in ["GET kuvo/setup/outputs", "GET kuvo/setup/outputs/events"] {
        let route = answers.routes.iter_mut().find(|route| route.route == name)
            .ok_or("The exported Outputs route has changed")?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200)
            else { return Err("The exported Outputs shape has changed".into()); };
        for name in ["total", "imageTotal"] {
            fields.0.to_mut().push(shape::Field {
                name: name.into(), optional: true, shape: serde_json::from_str(r#""number""#)?,
            });
        }
        // Each output's shelf (`images`, `data`, `code`, `docs`): the Rust box files it.
        let field = fields.0.to_mut().iter_mut().find(|field| field.name == "artifacts")
            .ok_or("The exported Outputs shape has changed")?;
        let Child::Owned(list) = &mut field.shape else { return Err("The exported Outputs shape has changed".into()) };
        let Shape::Compound(Compound::List(Child::Owned(item))) = list.as_mut()
            else { return Err("The exported Outputs shape has changed".into()) };
        let Shape::Compound(Compound::Object(row)) = item.as_mut()
            else { return Err("The exported Outputs shape has changed".into()) };
        row.0.to_mut().push(shape::Field {
            name: "shelf".into(), optional: true,
            shape: serde_json::from_str(r#"{"oneOf":[{"literal":"images"},{"literal":"data"},{"literal":"code"},{"literal":"docs"}]}"#)?,
        });
    }
    Ok(())
}

// COMPAT(2027-03-11): Activity is authored by the Rust box. Keep its additive fields in the Rust
// route types until the frozen TypeScript box's exported shapes are retired.
// Move this declaration into the native schema when the frozen export is retired.
fn extend_activity(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let mismatch = || "The exported Activity shape has changed";
    for name in ["GET kuvo/work", "GET kuvo/work/background/:session",
        "GET kuvo/work/background/:session/events"] {
        let route = answers.routes.iter_mut().find(|route| route.route == name)
            .ok_or_else(mismatch)?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200)
            else { return Err(mismatch().into()); };
        let field = fields.0.to_mut().iter_mut().find(|field| field.name == "activity")
            .ok_or_else(mismatch)?;
        let Child::Owned(activity) = &mut field.shape else { return Err(mismatch().into()); };
        let Shape::Compound(Compound::Object(activity)) = activity.as_mut()
            else { return Err(mismatch().into()); };
        for rows in ["sessions", "lastSeenSessions"] {
            let field = activity.0.to_mut().iter_mut().find(|field| field.name == rows)
                .ok_or_else(mismatch)?;
            let Child::Owned(list) = &mut field.shape else { return Err(mismatch().into()); };
            let Shape::Compound(Compound::List(Child::Owned(item))) = list.as_mut()
                else { return Err(mismatch().into()); };
            let Shape::Compound(Compound::Object(fields)) = item.as_mut()
                else { return Err(mismatch().into()); };
            fields.0.to_mut().push(shape::Field {
                name: "asking".into(),
                optional: true,
                shape: serde_json::from_str(r#"{"object":{"messageID":"string"}}"#)?,
            });
            // Since when it's been at work (Unix ms).
            fields.0.to_mut().push(shape::Field {
                name: "since".into(),
                optional: true,
                shape: serde_json::from_str(r#""number""#)?,
            });
        }
    }
    Ok(())
}

// The TypeScript export remains frozen. This optional field is the Rust
// box's presentation of a send (distinct from the agent's tool-protocol text).
fn extend_send_result(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let mismatch = || "The exported agent-tools shape has changed";
    let route = answers.routes.iter_mut().find(|route| route.route == "POST kuvo/agent-tools")
        .ok_or_else(mismatch)?;
    let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200)
        else { return Err(mismatch().into()); };
    let send_result: Child = serde_json::from_str(include_str!("send-result-shape.json"))?;
    fields.0.to_mut().push(shape::Field {
        name: "sendResult".into(),
        optional: true,
        shape: send_result.clone(),
    });
    route.answers.insert(503, Shape::Compound(Compound::Object(shape::Fields(vec![
        shape::Field { name: "retryToolCall".into(), optional: false, shape: serde_json::from_str(r#""bool""#)? },
        shape::Field { name: "message".into(), optional: false, shape: serde_json::from_str(r#""string""#)? },
        shape::Field { name: "sendResult".into(), optional: true, shape: send_result },
    ].into()))));
    Ok(())
}

// A Rust conversation's project-move action. Keep the TypeScript vectors frozen.
fn extend_session_actions(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let mismatch = || "The exported session actions shape has changed";
    let route = answers.routes.iter_mut().find(|route| route.route == "GET kuvo/sessions/:id/actions")
        .ok_or_else(mismatch)?;
    let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200)
        else { return Err(mismatch().into()); };
    let field = fields.0.to_mut().iter_mut().find(|field| field.name == "actions").ok_or_else(mismatch)?;
    let Child::Owned(list) = &mut field.shape else { return Err(mismatch().into()); };
    let Shape::Compound(Compound::List(Child::Owned(item))) = list.as_mut()
        else { return Err(mismatch().into()); };
    let Shape::Compound(Compound::Object(fields)) = item.as_mut()
        else { return Err(mismatch().into()); };
    let field = fields.0.to_mut().iter_mut().find(|field| field.name == "id").ok_or_else(mismatch)?;
    let Child::Owned(id) = &mut field.shape else { return Err(mismatch().into()); };
    let Shape::Compound(Compound::OneOf(choices)) = id.as_mut() else { return Err(mismatch().into()); };
    choices.to_mut().push(Child::Owned(Box::new(Shape::Compound(Compound::Literal(Literal::String("move".into()))))));
    Ok(())
}

// Rust-only edit-and-resend uses the ordinary prompt's attachments and
// metadata, plus UTF-8 pasted ranges in its newly written words.
fn extend_edit_resend(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    answers.routes.push(serde_json::from_value(serde_json::json!({
        "route": "POST kuvo/agents/api/session/:id/edit-resend",
        "feature": "agents.edit-resend",
        "body": {"object": {
            "messageID": "string", "id?": "string", "text?": "string",
            "files?": {"list": {"object": {"uri": "string", "name?": "string", "mime?": "string"}}},
            "metadata?": "any", "delivery?": "string",
            "pasted?": {"list": {"object": {"start": "number", "end": "number"}}}
        }},
        "answers": {"200": {"object": {"data": {"object": {"id": "string"}}}}}
    }))?);
    Ok(())
}

// The box names the unread conversations reachable from the Sessions sidebar. A whole
// projection accompanies even its delta lines; older clients ignore the optional field.
fn extend_session_unread(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    let mismatch = || "The exported session list shape has changed";
    for name in ["GET kuvo/sessions/list", "GET kuvo/sessions/list/events",
        "GET kuvo/setup/sessions/list/events"] {
        let route = answers.routes.iter_mut().find(|route| route.route == name)
            .ok_or_else(mismatch)?;
        let Some(Shape::Compound(Compound::Object(fields))) = route.answers.get_mut(&200)
            else { return Err(mismatch().into()); };
        fields.0.to_mut().push(shape::Field {
            name: "unreadSessions".into(),
            optional: true,
            shape: serde_json::from_str(include_str!("session-unread-shape.json"))?,
        });
    }
    Ok(())
}

// The box names the stalled sessions (a stuck command or silent agent): the visible row's
// optional fact, with the box's own short words. Additive; older clients ignore it.
fn extend_session_stalled(answers: &mut Answers) -> Result<(), Box<dyn Error>> {
    const STALL: &str = r#"{"object":{"reason":"string","since":"number","at?":"number","command?":"string","commandId?":"string","words?":"string","warning?":"bool"}}"#;
    for route in &mut answers.routes {
        let path: &[&str] = match route.route.as_str() {
            "GET kuvo/sessions/list"
            | "GET kuvo/sessions/list/events"
            | "GET kuvo/setup/sessions/list/events" => &["sessions", "*"],
            "GET kuvo/setup/sessions/events" => &["sessions", "*", "facts"],
            _ => continue,
        };
        let Some(answer) = route.answers.get_mut(&200) else { continue };
        reply_fields::add(answer, path, "stalled", STALL)?;
    }
    Ok(())
}

fn build() -> Result<(), Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let protocol = root.join("protocol");
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut answers: Answers = json(&crate_root.join("schema/routes.json"))?;
    let feature_source = read(&crate_root.join("FEATURES"), false)?;
    let features: Vec<String> = feature_source.lines().filter(|name| !name.is_empty()).map(str::to_owned).collect();
    if features.is_empty() || features.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err("FEATURES must name every feature once, in order".into());
    }
    // The baseline info includes its historical platform variants. Extend each
    // with the native capabilities not named by the original machine shape.
    let baseline: serde_json::Value = serde_json::to_value(&answers)?;
    let machine = baseline["routes"].as_array().and_then(|routes| routes.iter().find(|r| r["route"] == "GET kuvo/info"))
        .and_then(|r| r["answers"]["200"]["oneOf"].as_array())
        .and_then(|variants| variants.iter().find(|v| v["object"]["kind"]["literal"] == "machine"))
        .and_then(|v| v["object"]["features"]["list"]["oneOf"].as_array())
        .ok_or("Missing machine feature shape")?;
    let baseline: std::collections::BTreeSet<&str> = machine.iter().filter_map(|v| v["literal"].as_str()).collect();
    // COMPAT(2027-03-11): Old boxes may still report retired capabilities in info; keep the
    // historical literals readable without advertising them on new boxes.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    let retired = [
        "box.backups", "box.backups.relay", "box.backups.status", "groups", "groups.delete", "groups.edit", "groups.joinable",
        "groups.make", "groups.mentions", "groups.seats", "groups.task-title", "mcp.catalog", "setup.ready",
    ];
    if baseline.iter().any(|name| !retired.contains(name) && !features.iter().any(|feature| feature == name)) {
        return Err("FEATURES is missing a baseline feature".into());
    }
    let native: Vec<String> = features.iter().filter(|name| !baseline.contains(name.as_str())).cloned().collect();
    let mut native = native;
    native.push("vault.backup".into());
    extend_info(&mut answers, &native)?;
    extend_activity(&mut answers)?;
    reply_fields::extend(&mut answers)?;
    extend_outputs(&mut answers)?;
    extend_primary_bot(&mut answers)?;
    rehome_import::extend(&mut answers)?;
    extend_send_result(&mut answers)?;
    extend_session_actions(&mut answers)?;
    extend_session_unread(&mut answers)?;
    extend_session_stalled(&mut answers)?;
    session_prs::extend(&mut answers)?;
    bell_notices::extend(&mut answers)?;
    bot_import::extend(&mut answers)?;
    bot_memory::extend(&mut answers)?;
    pins::extend(&mut answers)?;
    file_previews::extend(&mut answers)?;
    message_files::extend(&mut answers)?;
    extend_edit_resend(&mut answers)?;
    project_removal::extend(&mut answers)?;
    project_remote::extend(&mut answers)?;
    project_place::extend(&mut answers)?;
    project_starts::extend(&mut answers)?;
    remove_kuvo::extend(&mut answers)?;
    installed_app::extend(&mut answers)?;
    queue_edit::extend(&mut answers)?;
    queue_preferences::extend(&mut answers)?;
    queue_words::extend(&mut answers)?;
    rental_export::extend(&mut answers)?;
    group_chats::extend(&mut answers)?;
    marketplace_fleet::extend(&mut answers)?;
    marketplace_look::extend(&mut answers)?;
    vault_backup::extend(&mut answers)?;
    vault_import::extend(&mut answers)?;
    vault_ssh::extend(&mut answers)?;
    vault_display::extend(&mut answers)?;
    vault_page::extend(&mut answers)?;
    setup_update::extend(&mut answers)?;
    conversation_find::extend(&mut answers)?;
    search_names::extend(&mut answers)?;
    skill_chat::extend(&mut answers)?;
    skill_import::extend(&mut answers)?;
    stale_lines::extend(&mut answers)?;
    model_look::extend(&mut answers)?;
    app_settings::extend(&mut answers)?;
    at_computer::extend(&mut answers)?;
    finished_pages::extend(&mut answers)?;
    free_model::extend(&mut answers)?;
    worded_facts::extend(&mut answers)?;
    // Only a failure before dispatch may say that the work was never sent.
    for route in &mut answers.routes {
        if matches!(route.route.as_str(),
            "POST kuvo/computers/:key/connect" | "GET kuvo/projects/remove"
            | "DELETE kuvo/projects" | "POST kuvo/moves")
        {
            route.answers.insert(503, serde_json::from_value(serde_json::json!({
                "object": {"message":"string","reason?":"string"}
            }))?);
        }
    }

    let required = read(&protocol.join("gate-required.txt"), false)?;
    let baseline: Vec<_> = required
        .lines()
        .find_map(|line| line.strip_prefix("# Baseline: "))
        .ok_or("gate-required.txt has no # Baseline: entry")?
        .split_whitespace()
        .collect();
    let mut required: Vec<_> = required
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty() && !name.starts_with('#'))
        .collect();
    required.sort_unstable();
    required.dedup();
    if baseline.is_empty()
        || baseline
            .iter()
            .any(|name| required.binary_search(name).is_err())
    {
        return Err("gate-required.txt must name baseline features in the required list".into());
    }

    let output = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR")?);
    // The generator and the external route table see the very same effective schema.
    let mut exported = serde_json::to_value(&answers)?;
    exported["about"] = serde_json::json!("Route shapes of the Rust box; generated by scripts/route-shapes.sh.");
    fs::write(output.join("answers.json"), serde_json::to_string_pretty(&exported)? + "\n")?;
    let feature_vector = serde_json::json!({
        "about": "Advertised features of the Rust box; generated by scripts/route-shapes.sh.",
        "scenarios": [{"name": "kuvo/info: advertised features", "steps": [{
            "send": "GET kuvo/info", "expect": {"machine": {"status": 200, "json": {"features": features}}}
        }]}]
    });
    fs::write(output.join("feature-vector.json"), serde_json::to_string_pretty(&feature_vector)? + "\n")?;
    let docs: serde_json::Value = json(&crate_root.join("schema/route-docs.json"))?;
    let mut routes = generate::routes(answers, &docs["routes"])?;
    let mut hash = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&routes, &mut hash);
    let knows = format!("{:016x}", std::hash::Hasher::finish(&hash));
    routes.push_str(&format!("/// Changes with what this version can read.\npub const KNOWS: &str = {knows:?};\n"));
    fs::write(output.join("routes.rs"), routes)?;
    fs::write(
        output.join("features.rs"),
        format!(
            "pub const FEATURES: &[&str] = &{features:?};\npub const REQUIRED: &[&str] = &{required:?};\npub(crate) const BASELINE: &[&str] = &{baseline:?};\n"
        ),
    )?;
    Ok(())
}

fn main() -> ExitCode {
    match build() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("kuvo_protocol: {error}");
            ExitCode::FAILURE
        }
    }
}
