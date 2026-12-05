//! Match the entire endpoint, not just the origin. Never send a local entry's
//! headers, credentials or URL back through the peer list.
use super::*;
use crate::config::{SERVERS, map_value_at};

pub(in crate::marketplace) fn app_revision(app: &InstalledApp) -> String {
    // A logo is presentation metadata, absent on older boxes. Keep their
    // connection checks compatible with new custom integration cards.
    let mut value = json!(app);
    value.as_object_mut().expect("installed app object").remove("logo");
    sha256_hex(crate::config::sorted_json(&value).as_bytes())
}

pub(in crate::marketplace) fn same_endpoint(a: &str, b: &str) -> bool {
    matches!((url::Url::parse(a), url::Url::parse(b)), (Ok(a), Ok(b)) if a == b)
}

impl MarketplaceService {
    pub(super) fn local_duplicates(&self, body: &Value, remove: bool) -> (u16, Value) {
        let url = str_at(body, "url");
        if !is_endpoint(url) {
            return no(400, "Enter an HTTPS MCP address.");
        }
        if !self.config.owns_settings() {
            return no(503, "This computer’s settings aren’t available.");
        }
        let SettingsRead::Ok(settings) = self.config.read_settings() else {
            return no(503, "This computer’s settings aren't available.");
        };
        let managed = crate::integrations::upgrade::integration_catalog(
            &crate::integrations::upgrade::integrations_file_for(&self.home, self.is_mac),
            self.is_mac,
        );
        let mut matches = map_value_at(&settings, &SERVERS)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(name, entry)| {
                !name.starts_with("marketplace-")
                    && ![kuvo_store::own_tools::SERVER, kuvo_store::own_tools::OLD_SERVER].contains(&name.as_str())
                    && !managed.iter().any(|i| i.id == **name)
                    && custom::local_id(&format!("local:here:{name}")).is_some()
                    && entry["type"] == "remote"
                    && entry["url"].as_str().is_some_and(|v| same_endpoint(v, url))
            })
            .collect::<Vec<_>>();
        matches.sort_by(|(a, _), (b, _)| a.cmp(b));
        let rows: Vec<_> = matches.iter().map(|(name, entry)| json!({"server":name,"revision":sha256_hex(crate::config::sorted_json(entry).as_bytes())})).collect();
        if !remove {
            return (200, json!({"items":rows}));
        }
        if matches.is_empty() {
            return (200, json!({}));
        }
        let requested = &body["items"];
        if requested != &json!(rows) {
            return no(
                409,
                "The existing integrations changed. Check the address again.",
            );
        }
        let changes: Vec<_> = matches
            .into_iter()
            .map(|(name, old)| json!({"path":[SERVERS[0],SERVERS[1],name],"was":old,"value":null}))
            .collect();
        match self.config.change_settings(&json!(changes)) {
            SettingsChanged::Ok(_) => (200, json!({})),
            SettingsChanged::Err {
                status, message, ..
            } => no(status, &message),
        }
    }

    pub(super) async fn endpoint_duplicates(
        &self,
        app: &InstalledApp,
        state: &Installations,
    ) -> (Vec<Value>, Vec<Value>) {
        let mut duplicates: Vec<_> = state
            .apps
            .iter()
            .filter(|a| a.id != app.id && same_endpoint(&a.url, &app.url))
            .map(|a| json!({"id":a.id,"title":a.title,"kind":"web","revision":app_revision(a)}))
            .collect();
        let computers = self.peers.computers(&self.computer_name);
        let results = futures_util::future::join_all(computers.iter().map(|c| async move {
            if !c.available || !c.supports_fleet {
                return (c, None);
            }
            let body = json!({"url":app.url});
            let result = if c.here {
                self.local_duplicates(&body, false)
            } else {
                self.peers
                    .forward(
                        &c.key,
                        PeerAct {
                            method: "POST".into(),
                            item: "endpoint-duplicates".into(),
                            body,
                        },
                    )
                    .await
            };
            (c, (result.0 == 200).then_some(result.1))
        }))
        .await;
        let mut unchecked = Vec::new();
        for (c, result) in results {
            if let Some(result) = result {
                for row in result["items"].as_array().into_iter().flatten() {
                    if let Some(server) = row["server"].as_str() {
                        duplicates.push(json!({"id":format!("local:{}:{server}",c.key),"title":server,"kind":"local","computer":c.key,"computerName":c.name,"revision":row["revision"]}));
                    }
                }
            } else {
                unchecked.push(json!({"key":c.key,"name":c.name}));
            }
        }
        duplicates.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        (duplicates, unchecked)
    }
    pub(super) async fn duplicate_view(&self, app: &InstalledApp) -> (u16, Value) {
        let state = match self.read_state() {
            Ok(state) => state,
            Err(e) => return e,
        };
        let (duplicates, unchecked) = self.endpoint_duplicates(app, &state).await;
        (
            200,
            json!({"duplicates":duplicates,"uncheckedComputers":unchecked}),
        )
    }

    pub(super) fn confirm_duplicates(
        &self,
        body: &Value,
        duplicates: &[Value],
        unchecked: &[Value],
    ) -> Result<(), (u16, Value)> {
        let conflict = || {
            (
                409,
                json!({"message":"An integration already uses that address, or the list changed. Check it again.",
            "duplicates":duplicates,"uncheckedComputers":unchecked}),
            )
        };
        match body["duplicateAction"].as_str() {
            Some("use-existing") => {
                let Some(existing) = duplicates.iter().find(|d| d["id"] == body["existing"]) else {
                    return Err(conflict());
                };
                Err((
                    200,
                    json!({"id":existing["id"],"kind":existing["kind"],"installed":true,"usedExisting":true}),
                ))
            }
            Some("replace") if body["duplicates"] == json!(duplicates) => Ok(()),
            Some("replace") => Err(conflict()),
            None if duplicates.is_empty() => Ok(()),
            None => Err(conflict()),
            _ => Err(no(400, "Choose how to handle the existing integration.")),
        }
    }

    pub(super) async fn save_web_app(
        &self,
        app: &InstalledApp,
        duplicates: &[Value],
        unchecked: &[Value],
        reject_taken: bool,
    ) -> (u16, Value) {
        let replace_apps: Vec<_> = duplicates
            .iter()
            .filter(|d| d["kind"] == "web" && d["id"] != app.id)
            .map(|d| json!({"id":d["id"],"revision":d["revision"]}))
            .collect();
        let item = if replace_apps.is_empty() {
            "save-app"
        } else {
            "replace-app"
        };
        let (status, mut value) = self
            .save(
                item,
                json!({"app":app,"rejectTaken":reject_taken,"replaceApps":replace_apps}),
                &[],
            )
            .await;
        if status == 200 {
            if !duplicates.is_empty() {
                let problems = self.replace_local_duplicates(app, duplicates).await;
                if let Some(list) = value["problems"].as_array_mut() {
                    list.extend(problems);
                } else {
                    value["problems"] = json!(problems);
                }
            }
            if !unchecked.is_empty() {
                value["uncheckedComputers"] = json!(unchecked);
            }
        }
        (status, value)
    }

    pub(super) async fn add_catalog_app(&self, app: &InstalledApp, body: &Value) -> (u16, Value) {
        let state = match self.read_state() {
            Ok(state) => state,
            Err(e) => return e,
        };
        let (duplicates, unchecked) = self.endpoint_duplicates(app, &state).await;
        if let Err(answer) = self.confirm_duplicates(body, &duplicates, &unchecked) {
            return answer;
        }
        self.save_web_app(app, &duplicates, &unchecked, false).await
    }

    pub(super) async fn replace_local_duplicates(
        &self,
        app: &InstalledApp,
        duplicates: &[Value],
    ) -> Vec<Value> {
        let mut problems = Vec::new();
        let computers = self.peers.computers(&self.computer_name);
        for duplicate in duplicates.iter().filter(|d| d["kind"] == "local") {
            if !computers.iter().any(|c| duplicate["computer"] == c.key) {
                problems.push(json!(format!(
                    "Couldn’t replace the old integration on {}. Check it again.",
                    str_at(duplicate, "computerName")
                )));
            }
        }
        for c in computers {
            let items: Vec<_> = duplicates
                .iter()
                .filter(|d| d["computer"] == c.key)
                .filter_map(|d| {
                    let (_, server) = custom::local_id(d["id"].as_str()?)?;
                    Some(json!({"server":server,"revision":d["revision"]}))
                })
                .collect();
            if items.is_empty() {
                continue;
            }
            let body = json!({"url":app.url,"items":items});
            let (status, _) = if c.here {
                self.local_duplicates(&body, true)
            } else if c.available {
                self.peers
                    .forward(
                        &c.key,
                        PeerAct {
                            method: "POST".into(),
                            item: "replace-endpoint".into(),
                            body,
                        },
                    )
                    .await
            } else {
                (503, Value::Null)
            };
            if status != 200 {
                problems.push(json!(format!(
                    "Couldn’t replace the old integration on {}. Check it again.",
                    c.name
                )));
            }
        }
        problems
    }
}
