//! One field for a web MCP endpoint or a local command. A local server is always
//! written on the chosen computer, with compare-and-set settings changes.
use super::*;
use crate::{
    config::{SERVERS, map_value_at},
    integrations::{
        mcp_setup::{command_words, command_words_windows, web_address},
        upgrade::{integration_catalog, integrations_file_for},
    },
    marketplace::{connections::has_authorization, installations::valid_headers},
};
use std::collections::BTreeMap;
use url::Url;

pub(in crate::marketplace) fn local_id(id: &str) -> Option<(&str, &str)> {
    let (computer, server) = id.strip_prefix("local:")?.split_once(':')?;
    (!computer.is_empty() && removable_local_name(server)).then_some((computer, server))
}

// Existing manually configured names (including dots and spaces) are config map keys, not paths.
fn removable_local_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with("marketplace-")
        && kuvo_store::own_tools::SERVER != name
        && kuvo_store::own_tools::OLD_SERVER != name
        && !name.chars().any(char::is_control)
}

fn valid_local_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}

fn suggested_command_name(words: &[String]) -> String {
    let program = words[0].rsplit(['/', '\\']).next().unwrap_or(&words[0]);
    let name = if matches!(program, "npx" | "bunx" | "uvx") {
        words
            .iter()
            .skip(1)
            .find(|word| !word.starts_with('-'))
            .map(String::as_str)
            .unwrap_or(program)
            .rsplit('/')
            .next()
            .unwrap_or(program)
            .split('@')
            .next()
            .unwrap_or(program)
    } else {
        program
    };
    name.strip_prefix("server-").unwrap_or(name).to_owned()
}

fn authorization_reference(value: &str) -> bool {
    let value = value.trim();
    let reference = if value.starts_with("{env:") {
        value
    } else {
        let Some((scheme, rest)) = value.split_once(' ') else {
            return false;
        };
        if scheme.is_empty()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        rest.trim()
    };
    reference
        .strip_prefix("{env:")
        .and_then(|s| s.strip_suffix('}'))
        .is_some_and(|name| {
            name.as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn string_map(body: &Value, name: &str) -> Option<BTreeMap<String, String>> {
    if body[name].is_null() {
        return Some(BTreeMap::new());
    }
    serde_json::from_value(body[name].clone()).ok()
}

/// Turning a server off or on: its answer carries the server's card as it is then.
pub(super) fn turns(action: &str) -> bool { matches!(action, "turn-off-local" | "turn-on-local") }

impl MarketplaceService {
    /// A server of this computer's own settings, as its row and page show it.
    pub(super) async fn server_card(&self, server: &str) -> Value {
        self.local_integration_cards().await.into_iter().find(|card| card["server"] == server).unwrap_or_default()
    }

    pub(super) async fn custom(&self, request: &kuvo_server::DispatchRequest, body: &Value) -> (u16, Value) {
        let new_flow = body.get("input").is_some();
        let input = str_at(body, "input").trim();
        let check = body["check"] == true;
        let keyed = body.get("apiKey").is_some();
        if keyed && (check || !new_flow || !input.starts_with("https://") || !body["apiKey"].is_object()) {
            return no(400,"Only send a key when adding an HTTPS address.");
        }
        if new_flow && input.is_empty() {
            return no(400, "Enter a link or a command.");
        }
        let url = if new_flow {
            // Only explicit links are unambiguous: server.exe and relative paths are commands.
            if input
                .split_whitespace()
                .next()
                .is_some_and(|first| first.contains("://"))
            {
                let Some(url) = web_address(input) else {
                    return no(400, "Enter a valid HTTPS address.");
                };
                url
            } else {
                let Some(computer) = self
                    .peers
                    .computers(&self.computer_name)
                    .into_iter()
                    .find(|c| opt(body, "computer").map_or(c.here, |key| c.key == key))
                else {
                    return no(400, "Choose a computer in your setup.");
                };
                return self
                    .local_on(
                        &computer.key,
                        if check { "check-local" } else { "add-local" },
                        body.clone(),
                    )
                    .await;
            }
        } else {
            str_at(body, "url").into()
        };
        if !is_endpoint(&url) {
            return no(
                400,
                "Enter an HTTPS MCP address without credentials or query parameters.",
            );
        }
        let explicit_name = opt(body, "name").or_else(|| opt(body, "title")).filter(|s| !s.trim().is_empty());
        let title = explicit_name
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if new_flow {
                    Url::parse(&url)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_owned))
                        .unwrap_or_default()
                } else {
                    String::new()
                }
            });
        let mut id = opt(body, "id")
            .map(str::to_owned)
            .unwrap_or_else(|| skill_name(&title));
        let Some(headers) = string_map(body, "headers").filter(valid_headers) else {
            return no(400, "Enter valid HTTP headers.");
        };
        if headers.values().any(|value| value.contains("{file:"))
            || headers.iter().any(|(name, value)| {
                let lower = name.to_ascii_lowercase();
                let credential = matches!(lower.as_str(), "authorization" | "api-key" | "x-api-key" | "x-auth-token" | "x-access-token");
                !kuvo_setup::marketplace_data::VaultHeader::allowed(name)
                    || (credential && !authorization_reference(value))
            })
        {
            return no(
                400,
                "Use the API key field for credentials. File references aren’t supported.",
            );
        }
        if !body["codemode"].is_null() && !body["codemode"].is_boolean() {
            return no(400, "Invalid Code Mode value.");
        }
        let mut app = InstalledApp {
            id: id.clone(),
            title: title.clone(),
            category: "Yours".into(),
            summary: opt(body, "summary").unwrap_or("Custom MCP server.").into(),
            auth: opt(body, "auth").unwrap_or("open").into(),
            url,
            origin: "custom".into(),
            logo: None,
            headers,
            codemode: body["codemode"].as_bool().filter(|on| *on),
            vault_header: None,
            installation: None,
        };
        if has_authorization(&app) {
            app.auth = "open".into();
        }
        if !valid_installed_app(&app) {
            return no(400, "Enter a valid name and address.");
        }
        // The add sheet needs a suggested name before the user chooses one. A
        // server demanding authentication may not expose its name until later.
        let mut probed = false;
        let mut challenge = None;
        if !keyed && new_flow && explicit_name.is_none() && !has_authorization(&app) && (!check || app.headers.is_empty()) {
            match self.connections.probe_app(&app).await {
                Ok((oauth, name, logo)) => {
                    probed = true;
                    if oauth.is_some() { app.auth = "oauth".into(); }
                    challenge = oauth;
                    if let Some(name) = name {
                        app.title = name;
                        if opt(body, "id").is_none() {
                            let suggested = skill_name(&app.title);
                            if is_item_id(&suggested) && suggested.len() <= 52 {
                                id = suggested;
                                app.id = id.clone();
                            }
                        }
                    }
                    app.logo = logo;
                }
                Err(e) if !check => return conn_pair(e),
                Err(_) => (),
            }
        }
        let catalog_taken = self.catalog.catalog().apps.iter().any(|a| a.id == id);
        if let Err(answer) = self.refresh_installations().await { return answer; }
        let state = match self.read_state() { Ok(state) => state, Err(e) => return e };
        let installed = state.apps.iter().find(|a| a.id == id);
        let installed_taken = installed.is_some();
        let same = installed.filter(|a| duplicates::same_endpoint(&a.url,&app.url));
        let (mut duplicates, unchecked) = self.endpoint_duplicates(&app, &state).await;
        // COMPAT(2027-03-11): Legacy callers can repeat their original add; new Add Integration
        // calls must explicitly use the existing app when its suggested ID matches.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        if (new_flow || body["duplicateAction"].is_string()) && let Some(existing) = same {
            duplicates.push(json!({"id":existing.id,"title":existing.title,"kind":"web","revision":duplicates::app_revision(existing)}));
            duplicates.sort_by(|a,b| a["id"].as_str().cmp(&b["id"].as_str()));
        }
        if check {
            let mut value = json!({"keySupported":true,"kind":"web","ready":true,"title":app.title,"name":app.title,"id":id,"url":app.url,
                "nameTaken":catalog_taken || installed_taken});
            if let Some(address) = super::super::integrations::display_address(&app.url) { value["address"] = json!(address); }
            if let Ok(url) = Url::parse(&app.url) {
                if let Some(host) = url.host_str() {
                    value["host"] = json!(host);
                    if let Some(item) = self.suggest_key(host.to_owned()).await { value["suggestedKey"] = item; }
                }
            }
            if !duplicates.is_empty() { value["duplicates"] = json!(duplicates); }
            if !unchecked.is_empty() { value["uncheckedComputers"] = json!(unchecked); }
            return (200,value);
        }
        if let Err(answer) = self.confirm_duplicates(body,&duplicates,&unchecked) { return answer; }
        let reuse = same.is_some() && body["duplicateAction"] == "replace";
        if catalog_taken && !reuse { return no(409, "A catalog app already uses that name."); }
        if installed_taken && new_flow && !reuse { return no(409, "An app already uses that name."); }
        if keyed && reuse { return no(409,"Choose a new name for this integration."); }
        if reuse { app = same.unwrap().clone(); challenge = None; }
        // The extra fields are understood only by the new projection. Don't save fields
        // an older main computer could silently discard, or project a keyed link there
        // without its headers.
        if (!app.headers.is_empty() || app.codemode.is_some())
            && let Some(peer) = self
                .peers
                .computers(&self.computer_name)
                .into_iter()
                .find(|c| !c.supports_integrations)
        {
            return no(
                409,
                &format!(
                    "{} needs a newer version of Kuvo for advanced integration settings. Try again after Kuvo updates automatically.",
                    peer.name
                ),
            );
        }
        let saved_key = if keyed {
            if state.apps.len() >= 60 && duplicates.is_empty() { return no(413,"Remove an integration first."); }
            match self.bind_key(request,&mut app,&body["apiKey"]).await {
                Ok(item) => Some(item),
                Err(pair) => return pair,
            }
        } else { None };
        if !keyed && new_flow && !reuse && !probed && !has_authorization(&app) {
            match self.connections.probe_app(&app).await {
                Ok((oauth, _, logo)) => {
                    if oauth.is_some() { app.auth = "oauth".into(); }
                    challenge = oauth;
                    app.logo = logo;
                },
                Err(e) => return conn_pair(e),
            }
        }
        // Resolve the provider before saving: if it needs a key instead, keep
        // the Add sheet open and focus the masked field.
        let discovery = if let Some(challenge) = challenge {
            match self.connections.discover_oauth(&app, challenge).await {
                Ok(discovered) => Some(discovered),
                Err(e) if e.needs_key => return (409,json!({"message":e.message,"needsKey":true,"host":crate::vault::site_of(&app.url)})),
                Err(e) => return conn_pair(e),
            }
        } else { None };
        let (status, mut value) = self.save_web_app(&app,&duplicates,&unchecked,new_flow && !reuse).await;
        if status != 200 && let Some(item) = saved_key.as_ref() {
            // A failed acknowledgement is not proof of a failed write. Never delete
            // an item that another computer may already have installed.
            if self.require_app(&id).is_ok_and(|kept| kept == app) {
                return (200,json!({"id":id,"kind":"web","installed":true}));
            }
            return (409,json!({"message":"The key is in the Vault. Check the integration and try again.","savedKey":item}));
        }
        if let Some(out) = value.as_object_mut() {
            out.insert("id".into(), json!(id));
        }
        if status == 200 && new_flow {
            value["kind"] = json!("web");
            if let Ok(kept) = self.require_app(&id) && (kept.auth == "open" || kept.vault_header.is_some()) {
                // The installation and its key are saved; a local enable failure is
                // reported beside them, never as a failed add that invites a second save.
                if let Err(e) = self.connections.enable_here(&kept).await {
                    if let Some(item) = saved_key.clone() { value["savedKey"] = item; }
                    value["enableError"] = json!(e.message);
                }
            }
            if app.auth == "oauth" && body["signInAll"] != true && !reuse {
                // COMPAT(2027-03-11): Older clients expect a local OAuth attempt whose callback and status they
                // send back here. Never silently start here for another selected computer.
                // Goes when all supported peers, clients and rollback releases use the replacement.
                if let Some(key) = opt(body, "computer") {
                    let selected = self.peers.computers(&self.computer_name).into_iter().find(|c| c.key == key);
                    if !selected.as_ref().is_some_and(|c| c.here) {
                        value["signInError"] = json!(match selected {
                            Some(c) => format!("The integration was added. Sign in on {} using the per-computer sign-in flow.", c.name),
                            None => "The integration was added, but the selected computer is no longer in your setup.".into(),
                        });
                        return (status, value);
                    }
                }
                // Start only against the record the main actually kept, never the proposal.
                match self.require_app(&id) {
                    Ok(kept) if kept.url == app.url && kept.auth == app.auth && kept.headers == app.headers => {
                        let started = match discovery {
                            Some(discovered) => self.connections.start_discovered(&kept, discovered).await,
                            None => self.connections.start_sign_in(&kept).await,
                        };
                        match started {
                            Ok(flow) => value["signIn"] = flow,
                            Err(e) => value["signInError"] = json!(e.message),
                        }
                    }
                    _ => value["signInError"] = json!("The integration was added. Wait for it to reach this computer before signing in."),
                }
            }
        }
        (status, value)
    }

    pub(super) async fn rename_app(&self, id: &str, body: &Value) -> (u16, Value) {
        if let Err(e) = self.refresh_installations().await { return e; }
        let app = match self.require_app(id) { Ok(app) => app, Err(e) => return e };
        if app.origin != "custom" { return no(400, "Only custom integrations can be renamed."); }
        let Some(name) = opt(body, "name").or_else(|| opt(body, "title")) else { return no(400, "Enter a name for the integration."); };
        self.save("rename-app", json!({"id": id, "name": name, "was": duplicates::app_revision(&app)}), &[]).await
    }

    pub(super) async fn remove_app_scope(&self, id: &str, scope: &str) -> (u16, Value) {
        match scope {
            "all" => self.save("remove-app", json!({"id": id}), &[]).await,
            "here" => {
                if let Err(e) = self.refresh_installations().await { return e; }
                let app = match self.require_app(id) { Ok(app) => app, Err(e) => return e };
                match self.connections.remove_here(&app).await {
                    Ok(problems) => (200, json!({"problems":problems})),
                    Err(e) => conn_pair(e),
                }
            }
            _ => no(400, "Choose whether to remove the integration here or on all computers."),
        }
    }

    pub(super) async fn local_on(&self, computer: &str, action: &str, body: Value) -> (u16, Value) {
        let Some(comp) = self
            .peers
            .computers(&self.computer_name)
            .into_iter()
            .find(|c| c.key == computer)
        else {
            return no(404, "That computer is no longer in your setup.");
        };
        if !comp.available {
            return no(409, "That computer isn’t available.");
        }
        if !comp.here && !comp.supports_integrations {
            return no(
                409,
                &format!(
                    "{} needs a newer version of Kuvo to add or remove integrations of its own. Try again after Kuvo updates automatically.",
                    comp.name
                ),
            );
        }
        let (status, mut value) = if comp.here {
            self.local_action(action, &body)
        } else {
            self.peers
                .forward(
                    &comp.key,
                    PeerAct {
                        method: "POST".into(),
                        item: action.into(),
                        body,
                    },
                )
                .await
        };
        if status == 200 {
            if comp.here && turns(action) { value["card"] = self.server_card(str_at(&value, "server")).await; }
            let server = value["server"].as_str().map(str::to_owned);
            if let Some(server) = server.filter(|_| value["card"].is_object()) {
                crate::marketplace::integrations::identify(&mut value["card"], &comp, &server);
            }
            value["computer"] = json!(comp.key);
            value["computerName"] = json!(comp.name);
            if let Some(server) = value["server"].as_str() {
                value["id"] = json!(format!("local:{}:{server}", comp.key));
            }
        }
        (status, value)
    }

    /// Turns a server in this computer's settings off or on.
    fn turn_local(&self, server: &str, on: bool) -> (u16, Value) {
        let settings = match self.config.read_settings() {
            SettingsRead::Ok(settings) => settings,
            SettingsRead::Problem(message) => return no(409, &message),
        };
        let Some(entry) = map_value_at(&settings, &[SERVERS[0], SERVERS[1], server])
            .filter(|entry| removable_local_name(server) && matches!(entry["type"].as_str(), Some("local" | "remote")))
        else { return no(404, MISSING) };
        let was = entry.get("disabled").cloned().unwrap_or(Value::Null);
        let value = if on { Value::Null } else { json!(true) };
        match self.config.change_settings(&json!([{"path":[SERVERS[0],SERVERS[1],server,"disabled"],"value":value,"was":was}])) {
            SettingsChanged::Ok(_) => (200, json!({"kind":"local","server":server})),
            SettingsChanged::Err { status, message, .. } => no(status, &message),
        }
    }

    pub(super) fn local_action(&self, action: &str, body: &Value) -> (u16, Value) {
        if !self.config.owns_settings() {
            return no(409, "This computer’s settings aren't available.");
        }
        if turns(action) {
            return self.turn_local(str_at(body, "server"), action == "turn-on-local");
        }
        let settings = match self.config.read_settings() {
            SettingsRead::Ok(settings) => settings,
            SettingsRead::Problem(message) => return no(409, &message),
        };
        let integrations =
            integration_catalog(&integrations_file_for(&self.home, self.is_mac), self.is_mac);
        let input = str_at(body, "input").trim();
        // Parse on the owning computer; recognise pasted Windows paths on any platform.
        let unquoted = input.trim_start_matches(['"', '\'']);
        let drive_path = unquoted.as_bytes().get(1..3).is_some_and(|b| b == b":\\");
        let windows_path = drive_path
            || ["\\\\", ".\\", "..\\"]
                .iter()
                .any(|prefix| unquoted.starts_with(*prefix));
        let words = if kuvo_os::platform::ON_WINDOWS || windows_path {
            command_words_windows(input)
        } else {
            command_words(input)
        };
        let title = opt(body, "title")
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| (!words.is_empty()).then(|| suggested_command_name(&words)))
            .unwrap_or_default();
        let server = if action == "remove-local" {
            str_at(body, "server").into()
        } else {
            title
                .trim()
                .replace(' ', "-")
                .chars()
                .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
                .collect::<String>()
        };
        let valid = if action == "remove-local" {
            removable_local_name(&server)
        } else {
            valid_local_name(&server) && !kuvo_store::own_tools::reserved_server(&server)
        };
        let managed_taken = !removable_local_name(&server) || integrations.iter().any(|i| i.id == server);
        if !valid || (action == "remove-local" && managed_taken) {
            return no(400, "Choose another name.");
        }
        let before = map_value_at(&settings, &[SERVERS[0], SERVERS[1], &server]);
        let name_taken = managed_taken || before.is_some();
        let value = if action == "remove-local" {
            if !before.is_some_and(|v| matches!(v["type"].as_str(), Some("local" | "remote"))) {
                return no(404, MISSING);
            }
            Value::Null
        } else {
            if words.is_empty() || words[0].is_empty() {
                return no(400, "Enter a command.");
            }
            if !body["codemode"].is_null() && !body["codemode"].is_boolean() {
                return no(400, "Invalid Code Mode value.");
            }
            let Some(env) = string_map(body, "environment").filter(|m| {
                m.keys().all(|key| {
                    key.as_bytes()
                        .first()
                        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
            }) else {
                return no(400, "Enter valid environment variables.");
            };
            if action == "check-local" {
                return (
                    200,
                    json!({"kind":"local","ready":true,"title":title,"server":server,"nameTaken":name_taken}),
                );
            }
            if name_taken {
                return no(409, "That computer already has an integration with that name.");
            }
            json!({"type":"local","command":words,"environment":env,"codemode":body["codemode"] == true})
        };
        match self.config.change_settings(
            &json!([{"path":[SERVERS[0],SERVERS[1],server],"value":value,"was":before}]),
        ) {
            SettingsChanged::Ok(_) => (200, json!({"kind":"local","server":server})),
            SettingsChanged::Err {
                status, message, ..
            } => no(status, &message),
        }
    }
}
