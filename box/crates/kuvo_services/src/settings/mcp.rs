//! MCP server settings, using the existing config, catalog and program routes.
use super::pages::{computer_title, said};
use super::*;
use kuvo_agents::{redact_credentials, tool_relay::{refers, sign_ins}};
use crate::integrations::{
    mcp_setup::{command_line, command_words, server_setups, web_address},
    upgrade::{integration_catalog, integrations_file_for},
};
use std::collections::BTreeMap;

struct Facts {
    config: Value,
    servers: Option<Vec<Value>>,
    integrations: BTreeMap<String, String>,
    where_: String,
}
fn str_of(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn pairs(value: &Value) -> Vec<Value> {
    value.as_object().into_iter().flatten().map(|(k,v)|json!({"key":k,"value":v.as_str().map(str::to_owned).unwrap_or_else(||v.to_string())})).collect()
}
fn command(entry: &Value) -> String {
    command_line(
        &entry["command"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )
}
async fn facts(ctx: &Context) -> Result<Facts, Refusal> {
    let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
    let info = ctx
        .ask(Method::GET, "kuvo/info", None)
        .await
        .unwrap_or_default();
    let mac = info["kind"] == "mac";
    let integrations = integration_catalog(&integrations_file_for(&ctx.settings.home, mac), mac)
        .into_iter()
        .map(|i| {
            (
                i.id.clone(),
                if i.title.is_empty() { i.id } else { i.title },
            )
        })
        .collect();
    let servers = ctx
        .engine_get("api/mcp")
        .await
        .and_then(|v| v.as_array().cloned());
    let title = computer_title(ctx).await;
    let where_ = super::pages::in_words(&title);
    Ok(Facts {
        config,
        servers,
        integrations,
        where_,
    })
}
fn form(known: &Facts, name: Option<&str>, entry: &Value) -> Value {
    let remote = entry["type"] == "remote";
    let custom = entry["oauth"].is_object();
    let where_ = &known.where_;
    let key_note = "To keep a key out of the settings file, write {env:NAME} to use one of your environment variables.";
    let mut fields = Vec::new();
    if name.is_none() {
        fields.push(json!({"id":"name","title":"Name","kind":"text","value":"","placeholder":"files, or paste its setup from the README"}));
    }
    let mut oauth = json!({"id":"oauth","title":"Sign in when the server asks","kind":"switch","value":custom||entry["oauth"]!=false,"shown":{"field":"runs","is":["remote"]},"line":if custom{"With the sign-in set up in the settings file."}else{"Turn off for a server that takes an API key in a header instead."}});
    if custom {
        oauth["can"] =
            json!({"why":"Its sign-in is set up in the settings file, so it can’t be changed here."});
    }
    fields.extend([
        json!({"id":"runs","title":"Runs","kind":"choice","value":if remote{"remote"}else{"local"},"choices":[{"id":"local","title":format!("On {where_}")},{"id":"remote","title":"On the web"}]}),
        json!({"id":"command","title":"Command","kind":"lines","mono":true,"value":command(entry),"placeholder":"npx -y @modelcontextprotocol/server-filesystem ~/Documents","shown":{"field":"runs","is":["local"]}}),
        json!({"id":"cwd","title":"Working folder","kind":"folder","value":str_of(&entry["cwd"]),"placeholder":"The project’s folder","folder":{"choose":"Choose…","clear":"The project’s folder","prompt":"Choose","message":"Choose the folder the server runs in."},"shown":{"field":"runs","is":["local"]}}),
        json!({"id":"environment","title":"Environment Variables","kind":"pairs","value":pairs(&entry["environment"]),"pairs":{"key":"NAME","value":"Value"},"line":format!("Each by its name, like GITHUB_TOKEN. {key_note}"),"shown":{"field":"runs","is":["local"]}}),
        json!({"id":"url","title":"URL","kind":"text","value":str_of(&entry["url"]),"placeholder":"https://example.com/mcp","shown":{"field":"runs","is":["remote"]}}),
        oauth,
        json!({"id":"headers","title":"Headers","kind":"pairs","value":pairs(&entry["headers"]),"pairs":{"key":"Header, like Authorization","value":"Value"},"line":key_note,"shown":{"field":"runs","is":["remote"]}}),
        json!({"id":"codemode","title":"Let the agent call its tools from code","kind":"switch","value":name.is_some()&&entry["codemode"]!=false,"line":"Code Mode: the agent looks up this server's tools and combines several in one step, which keeps each message small for a server with many tools. Smaller models may not find its tools this way."}),
    ]);
    let mut form = json!({"title":name.unwrap_or("Add Server"),"submit":if name.is_some(){"Save"}else{"Add Server"},"fields":fields});
    if name.is_none() {
        form["note"] = json!(format!(
            "A server on {where_} runs a command; one on the web is a URL."
        ));
    }
    form
}
pub async fn read(ctx: &Context) -> Value {
    let known = match facts(ctx).await {
        Ok(f) => f,
        Err(e) => {
            return unread(
                "mcp",
                "MCP Servers",
                said(e, "This computer's settings couldn't be read.").await,
            );
        }
    };
    let where_ = &known.where_;
    let mut entries = known.config["mcp"]["servers"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(n, v)| {
            v.is_object() && ![kuvo_store::own_tools::SERVER, kuvo_store::own_tools::OLD_SERVER].contains(&n.as_str()) && !known.integrations.contains_key(*n)
        })
        .collect::<Vec<_>>();
    entries.sort_by_key(|(a, _)| a.to_lowercase());
    // Each server the box signs in to that turned its sign-in down since you last signed in (as the
    // tools relay found, or as it was added): read off the page's thread.
    let here = mcp_sign_in::from_app_here(ctx);
    let flows = ctx.settings.mcp_sign_ins.now();
    let signing = entries.iter().filter_map(|(name, entry)| Some(((*name).clone(), mcp_sign_in::signs_in(name, entry)?, entry["url"].as_str()?.to_owned()))).collect::<Vec<_>>();
    let home = ctx.settings.home.clone();
    let wanted = tokio::task::spawn_blocking(move || {
        signing.into_iter().filter(|(_, integration, url)| sign_ins::wants_sign_in(&home, integration, url)).map(|(name, _, _)| name).collect::<std::collections::HashSet<_>>()
    })
    .await
    .unwrap_or_default();
    let mut sign_in = std::collections::HashSet::new();
    let items=entries.into_iter().map(|(name,entry)|{
        let on=entry["disabled"]!=true;
        let server=known.servers.as_ref().and_then(|s|s.iter().find(|s|s["name"]==name.as_str()));
        let signs=mcp_sign_in::signs_in(name,entry).is_some();
        // (For one the box signs in to, OpenCode's own copy asking for a sign-in says nothing: the
        // box's sign-in is what agents use.)
        let status=server.and_then(|s|s["status"]["status"].as_str()).filter(|s|!(signs&&matches!(*s,"needs_auth"|"needs_client_registration")));
        let line=entry["url"].as_str().filter(|s|!s.is_empty()).map(str::to_owned).unwrap_or_else(||command(entry));
        let row=format!("server-{name}");
        let flow=flows.iter().find(|flow|flow.row==row);
        // It asks for a sign-in, as it last turned one down since you signed in.
        let needs=signs&&status!=Some("connected")&&wanted.contains(name.as_str());
        if on&&needs&&flow.is_none(){sign_in.insert(row.clone());}
        let mut item=json!({"id":row,"title":name,"kind":"switch","value":on,"can":true,"actions":[{"id":"edit","title":"Edit…","form":form(&known,Some(name),entry)},{"id":"remove","title":"Remove…","style":"destructive","confirm":{"title":format!("Remove {name}?"),"body":"The agent loses its tools.","button":"Remove"}}]});
        if !line.is_empty(){item["line"]=json!(line);}
        // (Signed in by the box a moment ago: its tools were listed with the sign-in.)
        let signed=flow.is_some_and(|flow|flow.state==mcp_sign_in::State::Done);
        let badge=if !on{Some(("Off","quiet"))}else if signed{Some(("Connected","good"))}else if needs&&!matches!(status,Some("connected"|"pending"|"failed")){Some(("Needs sign-in","warning"))}else if known.servers.is_none(){None}else{Some(match status{Some("connected")=>("Connected","good"),Some("pending")=>("Connecting…","busy"),Some("needs_auth"|"needs_client_registration")=>("Needs sign-in","warning"),Some("failed")=>("Couldn’t connect","failed"),Some("disabled")=>("Off","quiet"),_=>("Not started","quiet")})};
        if let Some((words,tone))=badge{item["badge"]=json!({"words":words,"tone":tone});}
        if on&&status==Some("failed")&&let Some(error)=server.and_then(|s|s["status"]["error"].as_str()).map(str::trim).filter(|s|!s.is_empty()){item["notice"]=json!({"words":error,"tone":"warning"});}
        if let Some(flow)=flow{item["flow"]=mcp_sign_in::drawn(flow,here);}
        item
    }).collect::<Vec<_>>();
    let mut card = group(
        "servers",
        vec![
            json!({"id":"servers","title":"Servers","kind":"list","items":items,"empty":"None yet.","add":{"id":"add","title":"Add Server…","form":form(&known,None,&json!({}))}}),
        ],
    );
    // How a server is doing changes from moment to moment, so what follows from it is outside
    // its revision: a switch read a moment before still holds.
    for item in card["rows"][0]["items"].as_array_mut().into_iter().flatten() {
        if item["value"] == true && item["badge"]["tone"] == "failed" {
            item["actions"].as_array_mut().unwrap().insert(0, json!({"id":"try-again","title":"Try Again"}));
        }
        if item["id"].as_str().is_some_and(|row| sign_in.contains(row)) {
            item["actions"].as_array_mut().unwrap().insert(0, json!({"id":"sign-in","title":"Sign In…"}));
        }
    }
    card["title"] = json!("Servers");
    card["note"] = json!(format!(
        "A server on {where_} runs a command; one on the web is a URL."
    ));
    page("mcp", "MCP Servers", vec![card])
}
/// Where a server is: what's run and in which folder, or its address.
fn destination(entry: &Value) -> [&Value; 4] {
    ["type", "command", "cwd", "url"].map(|key| &entry[key])
}
/// Whether an entry has what can be a key: values only the person's own form shows, or a part of its
/// command or address that's never said to an agent or is filled in as it starts.
fn keeps_hidden(entry: &Value) -> bool {
    let key = |text: &str| redact_credentials(text) != text;
    ["headers", "environment", "oauth"].iter().any(|key| entry[key].as_object().is_some_and(|values| !values.is_empty()))
        || refers(&entry["command"]) || refers(&entry["url"])
        || key(str_of(&entry["url"])) || key(&command(entry))
        || entry["command"].as_array().into_iter().flatten().any(|word| key(str_of(word)))
}
struct Checked {
    answer: Value,
    entry: Value,
    id: Option<String>,
}
async fn checked(
    ctx: &Context,
    known: &Facts,
    name: Option<&str>,
    values: &Value,
    before: &Value,
) -> Checked {
    let mut values = values.clone();
    let mut fields = Vec::new();
    let mut ready = true;
    let mut fill = None;
    for at in if name.is_none() {
        vec!["name", "command"]
    } else {
        vec!["command"]
    } {
        let setups = server_setups(str_of(&values[at]));
        // (It would fill in the other fields, so what's saved isn't what an agent's card shows.)
        if ctx.for_agent && !setups.is_empty() {
            fields.push(json!({"id":at,"words":"Only the person can paste a server's setup text. Give its name, runs, and command or url each in its own field.","tone":"warning"}));
            ready = false;
            continue;
        }
        if setups.len() > 1 {
            fields.push(json!({"id":at,"words":format!("This sets up {} servers ({}). Paste one server’s part at a time.",setups.len(),setups.iter().map(|s|s.name.as_deref().unwrap_or("unnamed")).collect::<Vec<_>>().join(", ")),"tone":"warning"}));
            ready = false;
        }
        if setups.len() == 1 {
            let setup = &setups[0];
            let mut filled = json!({"runs":if setup.url.is_some(){"remote"}else{"local"}});
            if at == "name" {
                filled["name"] = json!(setup.name.as_deref().unwrap_or_default());
            }
            if let Some(url) = &setup.url {
                filled["url"] = json!(url);
                filled["headers"] = json!(pairs(&json!(setup.headers)));
            } else {
                filled["command"] = json!(command_line(&setup.command));
                filled["environment"] = json!(pairs(&json!(setup.environment)));
            }
            if let Some(obj) = values.as_object_mut() {
                obj.extend(filled.as_object().unwrap().clone());
            }
            fields.push(json!({"id":if at=="name"{if setup.url.is_some(){"url"}else{"command"}}else{at},"words":"Filled in from the setup you pasted.","tone":"good"}));
            fill = Some(filled);
        }
    }
    let id = if name.is_none() {
        let typed = str_of(&values["name"]).trim();
        let id = typed
            .replace(' ', "-")
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
            .collect::<String>();
        let warning = if id.is_empty() && !typed.is_empty() {
            Some("A name needs a letter or a number.".into())
        } else if kuvo_store::own_tools::reserved_server(&id) {
            Some("Kuvo uses that name for its own tools.".into())
        } else if let Some(title) = known.integrations.get(&id) {
            Some(format!(
                "{title} uses that name: add it in Integrations, or pick another name."
            ))
        } else if known.config["mcp"]["servers"].get(&id).is_some()
            || known
                .servers
                .as_ref()
                .is_some_and(|s| s.iter().any(|s| s["name"] == id))
        {
            Some(format!("There's a server called {id} already."))
        } else {
            None
        };
        if let Some(warning) = warning {
            fields.push(json!({"id":"name","words":warning,"tone":"warning"}));
            ready = false;
        } else if !id.is_empty() && id != typed {
            fields
                .push(json!({"id":"name","words":format!("It'll be called {id}."),"tone":"quiet"}));
        } else if id.is_empty() {
            fields.push(json!({"id":"name","words":if fill.is_some(){"Name it to add it with the setup you pasted."}else{"A short name without spaces. The server's tools are named after it."},"tone":"quiet"}));
            ready = false;
        }
        Some(id)
    } else {
        None
    };
    let remote = values["runs"] == "remote";
    let mut entry = before.as_object().cloned().unwrap_or_default();
    for key in ["command", "cwd", "environment", "url", "headers", "oauth"] {
        entry.shift_remove(key);
    }
    entry.insert(
        "type".into(),
        json!(if remote { "remote" } else { "local" }),
    );
    if remote {
        if before["oauth"].is_object() {
            entry.insert("oauth".into(), before["oauth"].clone());
        } else if values["oauth"] == false {
            entry.insert("oauth".into(), json!(false));
        }
        let typed = str_of(&values["url"]).trim();
        match web_address(typed) {
            Some(url) => {
                if url != typed {
                    fields.push(json!({"id":"url","words":format!("It'll be saved as {url}."),"tone":"quiet"}));
                }
                entry.insert("url".into(), json!(url));
            }
            None => {
                ready = false;
                fields.push(json!({"id":"url","words":if typed.is_empty(){"Its address, like https://example.com/mcp."}else{"That isn’t a web address. Give one like https://example.com/mcp."},"tone":if typed.is_empty(){"quiet"}else{"warning"}}));
            }
        }
    } else {
        let words = command_words(str_of(&values["command"]));
        if words.is_empty() {
            ready = false;
            if !fields.iter().any(|f| f["id"] == "command") {
                fields.push(
                    json!({"id":"command","words":"The command that starts it.","tone":"quiet"}),
                );
            }
        } else {
            if !fields.iter().any(|f| f["id"] == "command") {
                let name = percent_encoding::utf8_percent_encode(
                    &words[0],
                    percent_encoding::NON_ALPHANUMERIC,
                )
                .to_string();
                if let Ok(found) = ctx
                    .ask(Method::GET, &format!("kuvo/programs?name={name}"), None)
                    .await
                {
                    let program = str_of(&found["name"]);
                    if found["path"].is_string() {
                        fields.push(json!({"id":"command","words":format!("{program} is on {}.",known.where_),"tone":"good"}));
                    } else if found["unknown"] != true && !program.is_empty() {
                        let fix = match source_of(program) {
                            Some(source) => format!(". It comes with {source}: install that there first."),
                            None => ". Install it there first, or use a command it has.".into(),
                        };
                        fields.push(json!({"id":"command","words":format!("{program} isn’t on {}{fix}",known.where_),"tone":"warning"}));
                    }
                }
            }
            entry.insert("command".into(), json!(words));
        }
        let cwd = str_of(&values["cwd"]).trim();
        if !cwd.is_empty() {
            entry.insert("cwd".into(), json!(cwd));
        }
    }
    let field = if remote { "headers" } else { "environment" };
    let mut kept = serde_json::Map::new();
    for pair in values[field]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p.is_object())
    {
        let key = str_of(&pair["key"]).trim();
        let value = str_of(&pair["value"]);
        if key.is_empty() && value.is_empty() {
            continue;
        }
        let warning = if key.is_empty() {
            Some("Give each value a name.".into())
        } else if !remote
            && (!key
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            Some(format!(
                "{key} isn't a variable's name: letters, digits and underscores, like GITHUB_TOKEN."
            ))
        } else if kept.contains_key(key) {
            Some(format!("{key} is given twice."))
        } else {
            None
        };
        if let Some(warning) = warning {
            ready = false;
            fields.push(json!({"id":field,"words":warning,"tone":"warning"}));
        } else {
            kept.insert(key.into(), json!(value));
        }
    }
    if !kept.is_empty() {
        entry.insert(field.into(), json!(kept));
    }
    entry.insert("codemode".into(), json!(values["codemode"] == true));
    let entry = Value::Object(entry);
    // A reference is filled in with a variable or a file of this computer as the server starts, so an
    // agent gives none: neither as it wrote it nor as it would be saved. One that's there stays.
    if ctx.for_agent {
        for id in ["name", "command", "cwd", "url"] {
            let had = if id == "command" { command(before) } else { str_of(&before[id]).to_owned() };
            if (refers(&values[id]) && str_of(&values[id]) != had) || (refers(&entry[id]) && entry[id] != before[id]) {
                ready = false;
                fields.push(json!({"id":id,"words":"{env:…} and {file:…} fill in a variable or a file of this computer, which can be a key. Only the person adds those, in the app: Marketplace › Yours. Leave them out.","tone":"warning"}));
            }
        }
    }
    // What's hidden from an agent stays where the person put it: it never goes to an address or a
    // program the agent chose.
    if ctx.for_agent && ready && keeps_hidden(before) && destination(&entry) != destination(before) {
        ready = false;
        fields.push(json!({"id":if remote {"url"} else {"command"},"words":format!(
            "{} has something that can be a key: in its command or address, its headers, its environment variables or a sign-in of its own. It would go along to the new place, so only the person changes where it runs, and enters them again there: Marketplace › Yours.",
            name.unwrap_or("It")),"tone":"warning"}));
    }
    let mut answer = json!({"ready":ready,"fields":fields});
    if ctx.for_agent {
        answer["saves"] = json!({"name":id,"url":entry["url"]});
    }
    if let Some(fill) = fill {
        answer["values"] = fill;
    }
    Checked {
        answer,
        entry,
        id,
    }
}
/// What a missing program comes with, for the ones servers' READMEs use most.
fn source_of(program: &str) -> Option<&'static str> {
    Some(match program.rsplit('/').next().unwrap_or(program) {
        "npx" | "npm" | "node" => "Node.js",
        "uvx" | "uv" => "uv",
        "docker" => "Docker",
        "python" | "python3" | "pip" | "pip3" => "Python",
        "bun" | "bunx" => "Bun",
        "deno" => "Deno",
        _ => return None,
    })
}
pub async fn check(ctx: &Context, at: &Value, action: &Value, values: &Value) -> Value {
    let Ok(known) = facts(ctx).await else {
        return json!({"ready":false,"fields":[]});
    };
    let name = if action["id"] == "edit" {
        str_of(&at["id"]).strip_prefix("server-")
    } else {
        None
    };
    let before = name
        .map(|n| &known.config["mcp"]["servers"][n])
        .unwrap_or(&Value::Null);
    checked(ctx, &known, name, values, before).await.answer
}
async fn write(ctx: &Context, path: Vec<&str>, value: Value, was: &Value) -> Result<(), Refusal> {
    ctx.ask(
        Method::PATCH,
        "kuvo/config",
        Some(json!({"changes":[{"path":path,"value":value,"was":was}]})),
    )
    .await?;
    Ok(())
}
pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let known = facts(ctx).await?;
    let id = str_of(&at["id"]);
    if let Some(name) = id.strip_prefix("server-") {
        let entry = &known.config["mcp"]["servers"][name];
        if !entry.is_object()
            || (entry["disabled"] != true) != at["value"].as_bool().unwrap_or_default()
        {
            return Err(stale(read(ctx).await));
        }
        if value == &at["value"] {
            return Ok(());
        }
        return write(
            ctx,
            vec!["mcp", "servers", name, "disabled"],
            if value == true {
                Value::Null
            } else {
                json!(true)
            },
            &entry["disabled"],
        )
        .await;
    }
    Err(bad("That isn't something to change."))
}
pub async fn act(ctx: &Context, at: &Value, action: &Value, values: &Value) -> Result<(), Refusal> {
    let known = facts(ctx).await?;
    let id = str_of(&at["id"]);
    let action = str_of(&action["id"]);
    let name = id.strip_prefix("server-");
    let before = name
        .map(|n| &known.config["mcp"]["servers"][n])
        .unwrap_or(&Value::Null);
    if action == "remove" {
        let name = name.ok_or_else(no_action)?;
        if !before.is_object() {
            return Err(stale(read(ctx).await));
        }
        write(ctx, vec!["mcp", "servers", name], Value::Null, before).await?;
        mcp_sign_in::cancel(ctx, id).await;
        mcp_sign_in::forget(&ctx.settings, name, before).await;
        return Ok(());
    }
    if let Some(name) = name
        && matches!(action, "sign-in" | "finish" | "cancel" | "dismiss")
    {
        if !before.is_object() {
            return Err(stale(read(ctx).await));
        }
        return match action {
            "sign-in" => {
                let not_asked = || refused(StatusCode::CONFLICT, format!("{name} doesn't ask for a sign-in now."));
                mcp_sign_in::signs_in(name, before).ok_or_else(not_asked)?;
                match mcp_sign_in::start(ctx, id, name, before, &known.where_).await {
                    Ok(mcp_sign_in::Started::Yes) => Ok(()),
                    Ok(mcp_sign_in::Started::NotAsked) => Err(not_asked()),
                    Err((status, words)) => Err(refused(status, words)),
                }
            }
            "finish" => mcp_sign_in::finish(ctx, id, str_of(&at["flow"]["id"]), str_of(&values["code"]).trim(), values.get("flowId")).await,
            _ => {
                mcp_sign_in::cancel(ctx, id).await;
                Ok(())
            }
        };
    }
    if action == "try-again" {
        let name = name.ok_or_else(no_action)?;
        // The failed status came from a running OpenCode. If it parked meanwhile,
        // don't wake it just to reconnect: the next OpenCode conversation will connect.
        let engine = crate::integrations::routes::EngineClient::new(Some(ctx.settings.engine.clone()));
        if let Some(target) = engine.target().await {
            engine.reconnect_everywhere(&target, name).await;
        }
        return Ok(());
    }
    if (id == "servers" && action == "add") || name.is_some() && action == "edit" {
        let checked = checked(ctx, &known, name, values, before).await;
        if checked.answer["ready"] != true {
            let words = checked.answer["fields"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|f| f["tone"] == "warning")
                .and_then(|f| f["words"].as_str())
                .unwrap_or("Fill in what it needs first.");
            return Err(Refusal::json(
                StatusCode::BAD_REQUEST,
                json!({"message":words,"fields":checked.answer["fields"]}),
            ));
        }
        let Some(name) = name else {
            let id = checked.id.ok_or_else(no_action)?;
            // Added by someone else since the check: a name taken, not a stale page.
            write(ctx, vec!["mcp", "servers", &id], checked.entry.clone(), before).await.map_err(|e| {
                if e.status() != StatusCode::CONFLICT { return e; }
                let words = format!("There's a server called {id} already.");
                Refusal::json(StatusCode::BAD_REQUEST, json!({"message":words,"fields":[{"id":"name","words":words,"tone":"warning"}]}))
            })?;
            // One that asks for a sign-in is signed in to at once: its page opens where it was added.
            // (Added all the same: one that couldn't start says why under its row.)
            if let Some(integration) = mcp_sign_in::signs_in(&id, &checked.entry) {
                let row = format!("server-{id}");
                if let Err((_, words)) = mcp_sign_in::start(ctx, &row, &id, &checked.entry, &known.where_).await {
                    mcp_sign_in::failed(&ctx.settings, &row, &id, &integration, &words);
                }
            }
            return Ok(());
        };
        let was = mcp_sign_in::signs_in(name, before);
        let now = mcp_sign_in::signs_in(name, &checked.entry);
        write(ctx, vec!["mcp", "servers", name], checked.entry, before).await?;
        // (Set up at another address, or to sign in no more: the old sign-in, and one under way,
        // go.)
        if was.is_some() && was != now {
            mcp_sign_in::cancel(ctx, &format!("server-{name}")).await;
            mcp_sign_in::forget(&ctx.settings, name, before).await;
        }
        return Ok(());
    }
    Err(no_action())
}

const SIGNS_IN: &str = "Only the person signs in to a server: Marketplace › Yours.";

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub(super) const MARKS: &[Marked] = &[
    elsewhere("server-*", None, "service_change"),
    asks("servers", Some("add")),
    asks("server-*", Some("edit")),
    elsewhere("server-*", Some("remove"), "service_change"),
    asks("server-*", Some("try-again")),
    never("server-*", Some("sign-in"), SIGNS_IN),
    never("server-*", Some("finish"), SIGNS_IN),
    never("server-*", Some("open-sign-in"), SIGNS_IN),
];
