//! The stand-in's Vault (`kuvo/settings/vault`), as a box describes it (PROTOCOL.md, "A box's
//! settings", Vault; docs/architecture/vault-08.md): a fixed page in the 0.8 box's shape and words
//! (`vault.json`, written after the Rust box's `settings/vault.rs`: Website Sign-ins and SSH Keys,
//! each row's who line and exceptions), the checks its Add forms answered, and what's sent kept for
//! tests. A pasted SSH key's check (`kuvo/vault/ssh-key/check`) and the 0.7 sign-ins' hand-over
//! (`kuvo/box/rehome`) answer as a test sets them. Show's
//! values (`kuvo/vault/items/<id>/values`) are made up here, never in the fixture: each read is kept
//! (`shown`), as the vault notes one. No vault logic is copied: an action changes only what a test
//! looks for (an answered ask goes, a renamed item shows its name, a deleted one goes).

use serde_json::{Value, json};

use super::Settings;

/// What the real box answered: the section's line in `kuvo/settings`, its page, the page locked,
/// its form's checks, and its items' titles by row.
const FIXTURE: &str = include_str!("vault.json");

#[derive(Clone, Debug)]
pub struct Vault {
    /// Its section is listed (tests that don't look at it leave it out).
    pub on: bool,
    /// Its vault is locked, as after its computer restarted.
    pub locked: bool,
    page: Value,
    /// What was sent, in order: the row, the action, its values.
    pub sent: Vec<(String, String, Value)>,
    /// The values route read, in order: each item's id (Show).
    pub shown: Vec<String>,
    /// The values `…/check` was sent, in order.
    pub checked: Vec<Value>,
    /// The keys `kuvo/vault/ssh-key/check` was sent, in order.
    pub keys_checked: Vec<String>,
    /// `kuvo/box/rehome`'s answer, where there's a move to say (the 0.7 sign-ins' hand-over).
    pub rehome: Option<Value>,
    /// What `POST kuvo/box/rehome` was sent, in order.
    pub rehome_sent: Vec<Value>,
    /// An item only another computer holds that isn't answering: its row, and the box's words
    /// refusing a change to it (#5646).
    pub unanswering: Option<(String, String)>,
}

impl Default for Vault {
    fn default() -> Vault {
        Vault { on: false, locked: false, page: fixture()["page"].clone(), sent: Vec::new(), shown: Vec::new(), checked: Vec::new(), keys_checked: Vec::new(), rehome: None, rehome_sent: Vec::new(), unanswering: None }
    }
}

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("the Vault fixture")
}

/// The made-up value an item's field shows here (never a real one, never in the fixture).
pub fn made_up(item: &str, field: &str) -> String {
    format!("stand-in-{field}-{}", item.trim_start_matches("v_"))
}

fn refused(status: u16, message: &str) -> (u16, Value) {
    (status, json!({ "message": message }))
}

fn rows_mut(page: &mut Value, change: &mut dyn FnMut(&mut Value)) {
    for group in page.get_mut("groups").and_then(Value::as_array_mut).into_iter().flatten() {
        for row in group.get_mut("rows").and_then(Value::as_array_mut).into_iter().flatten() {
            for item in row.get_mut("items").and_then(Value::as_array_mut).into_iter().flatten() {
                change(item);
            }
            change(row);
        }
    }
}

fn find(page: &Value, id: &str) -> Option<Value> {
    page["groups"].as_array()?.iter().flat_map(|group| group["rows"].as_array().into_iter().flatten()).flat_map(|row| std::iter::once(row).chain(row["items"].as_array().into_iter().flatten())).find(|row| row["id"] == json!(id)).cloned()
}

fn changed(row: &mut Value) {
    let revision = row["revision"].as_str().unwrap_or_default().to_owned();
    row["revision"] = json!(format!("{revision}~"));
}

impl Vault {
    pub fn section() -> Value {
        fixture()["section"].clone()
    }

    /// A page with `count` more website sign-ins (`site-<n>.example`, `user<n>@example.com`), as a
    /// vault of a thousand reads.
    pub fn with_sign_ins(&mut self, count: usize) {
        let page = &mut self.page;
        let Some(list) = page["groups"].as_array_mut().into_iter().flatten().flat_map(|group| group["rows"].as_array_mut().into_iter().flatten()).find(|row| row["id"] == json!("items")) else { return };
        let template = list["items"][0].clone();
        let items = list["items"].as_array_mut().expect("items");
        for n in 0..count {
            let mut item = template.clone();
            item["id"] = json!(format!("item-v_many{n:05}"));
            item["title"] = json!(format!("Site {n}"));
            item["line"] = json!(format!("Sign-in · user{n}@example.com · site-{n}.example · My bots"));
            items.push(item);
        }
        list["search"] = json!({ "placeholder": "Search the vault", "empty": "Nothing in the vault matches “{query}”." });
        changed(list);
    }

    /// Stripe's sign-in kept only on `holder`, as the box says an item another computer holds
    /// (#5646): edited and deleted from here, nothing of its value shown or compared, and who can
    /// use it set where it's held; `away`, as it is while that computer is away; `answering`
    /// false, a change to it refused in the box's words, the item as it was.
    pub fn held_elsewhere(&mut self, holder: &str, away: bool, answering: bool) {
        let id = "item-v_stripe0001";
        let note = if away { format!("{holder} is away. It holds this item.") } else { format!("{holder} holds this item.") };
        rows_mut(&mut self.page, &mut |row| {
            if row["id"] != json!(id) {
                return;
            }
            row["line"] = json!(if away { "Sign-in · sam@acme.dev · dashboard.stripe.com · My bots".to_owned() } else { format!("Sign-in · sam@acme.dev · dashboard.stripe.com · My bots · {note}") });
            row["badge"] = json!({ "words": format!("Only on {holder}"), "tone": "quiet" });
            for action in row["actions"].as_array_mut().into_iter().flatten() {
                match action["id"].as_str() {
                    Some("edit") => {
                        if let Some(fields) = action["form"]["fields"].as_array_mut() {
                            fields.retain(|field| field["id"] != json!("onlyHere"));
                            for field in fields.iter_mut().filter_map(Value::as_object_mut) {
                                if field.remove("shows").is_some() {
                                    field.insert("line".into(), json!(format!("Kept only on {holder}, so it can’t be shown here.")));
                                }
                                field.remove("checkSecret");
                            }
                        }
                        action["form"]["note"] = json!(format!("{holder} saves the change. A value left empty stays as it is."));
                        if away {
                            action["can"] = json!({ "why": format!("{holder} is away. It can be changed once it’s back.") });
                        }
                    }
                    Some("delete") if away => action["can"] = json!({ "why": format!("{holder} is away. It can be deleted once it’s back.") }),
                    Some("delete") => {}
                    _ if action["copies"].is_null() => action["can"] = json!({ "why": note }),
                    _ => {}
                }
            }
            changed(row);
        });
        self.unanswering = (!answering).then(|| (id.to_owned(), format!("{holder} isn’t answering, so nothing was changed. Try again once it’s back.")));
    }

    /// The vault holds nothing yet, as a new one reads.
    pub fn empty(&mut self) {
        let page = &mut self.page;
        for group in page["groups"].as_array_mut().into_iter().flatten() {
            for row in group["rows"].as_array_mut().into_iter().flatten() {
                if let Some(items) = row.get_mut("items").and_then(Value::as_array_mut) {
                    items.clear();
                }
            }
        }
        if let Some(groups) = page["groups"].as_array_mut() {
            groups.retain(|group| group["id"] != json!("asks") && group["id"] != json!("pause"));
        }
    }

    pub fn page(&self) -> Value {
        if self.locked { fixture()["locked"].clone() } else { self.page.clone() }
    }

    /// Takes a row out wherever it is (an answered ask, a deleted item), and a group left empty.
    fn take_out(&mut self, id: &str) {
        for group in self.page.get_mut("groups").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(rows) = group.get_mut("rows").and_then(Value::as_array_mut) {
                rows.retain(|row| row["id"] != json!(id));
                for row in rows.iter_mut() {
                    if let Some(items) = row.get_mut("items").and_then(Value::as_array_mut) {
                        let before = items.len();
                        items.retain(|item| item["id"] != json!(id));
                        if items.len() != before {
                            changed(row);
                        }
                    }
                }
            }
        }
        if let Some(groups) = self.page.get_mut("groups").and_then(Value::as_array_mut) {
            groups.retain(|group| group["rows"].as_array().is_some_and(|rows| !rows.is_empty()));
        }
    }
}

impl Settings {
    pub(super) fn vault_answer(&mut self, method: &str, segments: &[&str], body: &Value) -> Option<(u16, Value)> {
        if let (Some(rehome), ["kuvo", "box", "rehome"]) = (self.vault.rehome.as_mut(), segments) {
            if method == "POST" {
                self.vault.rehome_sent.push(body.clone());
                if body["signIns"] == json!(true) {
                    rehome["signIns"] = json!({ "state": "asking" });
                }
                if let Some(dismissed) = body["signInsDismissed"].as_bool() {
                    rehome["signInsDismissed"] = json!(dismissed);
                }
            }
            // What a test leaves out, as a box says it of a move that's done.
            let mut said = json!({ "state": null, "way": null, "step": null, "tries": 0, "nextTry": null, "waitingSince": null, "overdue": false, "failed": null, "movedAt": null, "keptUntil": null, "owed": [], "asked": null, "from": null, "to": null });
            if let (Some(said), Some(set)) = (said.as_object_mut(), rehome.as_object()) {
                said.extend(set.iter().map(|(name, value)| (name.clone(), value.clone())));
            }
            return Some((200, said));
        }
        if !self.vault.on {
            return None;
        }
        // A pasted key, as the box reads it: one with a passphrase refused in its words.
        if let ("POST", ["kuvo", "vault", "ssh-key", "check"]) = (method, segments) {
            let key = body["privateKey"].as_str().unwrap_or_default().to_owned();
            self.vault.keys_checked.push(key.clone());
            return Some(if key.contains("ENCRYPTED") || key.contains("aes256-ctr") {
                refused(400, "This key has a passphrase: Kuvo Code's agent uses keys without one (ssh-keygen -p takes it off a copy).")
            } else if key.contains("BEGIN OPENSSH PRIVATE KEY") && key.contains('\n') {
                (200, json!({ "sshKeyType": "Ed25519", "sshKeyBits": 256, "sshFingerprint": "SHA256:q3TnV0gYb8m1kJ2pWcZr7QxLs4dEo9fUa0Nv5Lm0" }))
            } else {
                refused(400, "This isn’t a private key Kuvo can read. Paste an Ed25519, RSA or ECDSA key, as it is in its file.")
            });
        }
        if let ("GET", ["kuvo", "vault", "items", id, "values"]) = (method, segments) {
            if self.vault.locked {
                return Some(refused(423, "This computer's vault is locked since it started again."));
            }
            let id = id.to_string();
            let fields = ["password", "value", "text", "issuer_id"];
            self.vault.shown.push(id.clone());
            return Some((200, json!({ "values": fields.iter().map(|field| (field.to_string(), json!(made_up(&id, field)))).collect::<serde_json::Map<_, _>>() })));
        }
        let ["kuvo", "settings", "vault", tail @ ..] = segments else { return None };
        let page = self.vault.page();
        Some(match (method, tail) {
            ("GET", []) | ("GET", ["events"]) => (200, page),
            ("PATCH", []) => {
                let Some(id) = body["row"].as_str() else { return Some(refused(400, "Name the row to change (row).")) };
                let Some(at) = find(&page, id) else { return Some(refused(404, "That isn’t on this page now.")) };
                if at["revision"] != body["was"] {
                    return Some((409, json!({ "message": "It changed since you read it.", "page": page })));
                }
                let Some(on) = body["value"].as_bool() else { return Some(refused(400, "Send true or false.")) };
                rows_mut(&mut self.vault.page, &mut |row| {
                    if row["id"] == json!(id) {
                        row["value"] = json!(on);
                        changed(row);
                    }
                });
                (200, self.vault.page())
            }
            ("POST", [row, action, rest @ ..]) => {
                let Some(at) = find(&page, row) else { return Some(refused(404, "That isn’t on this page now.")) };
                let offered = at["actions"].as_array().into_iter().flatten().chain(at.get("add")).find(|each| each["id"] == json!(action)).cloned();
                let Some(offered) = offered else { return Some(refused(404, "That isn't something it does.")) };
                let was = offered["form"]["revision"].as_str().map(|form| json!(form)).unwrap_or_else(|| at["revision"].clone());
                if was != body["was"] {
                    return Some((409, json!({ "message": "It changed since you read it.", "page": page })));
                }
                if rest == ["check"] {
                    self.vault.checked.push(body["values"].clone());
                    let checks = fixture()["checks"].clone();
                    let values = &body["values"];
                    // (The real box's words for what's typed: nothing yet, a value too short, or ready.)
                    let key = if values["name"].as_str().is_none_or(str::is_empty) { "items/add" } else if values["password"].as_str().is_some_and(|typed| typed.chars().count() < 4) { "items/add/short" } else { "items/add/ready" };
                    return Some((200, if *row == "items" { checks[key].clone() } else { json!({ "fields": [], "ready": true }) }));
                }
                if let Some((_, words)) = self.vault.unanswering.as_ref().filter(|(held, _)| held == row && matches!(*action, "edit" | "delete")) {
                    return Some(refused(503, words));
                }
                self.vault.sent.push((row.to_string(), action.to_string(), body["values"].clone()));
                let row = row.to_string();
                match *action {
                    "delete" | "no" | "once" | "always" | "give" | "go-on" => self.vault.take_out(&row),
                    "edit" => {
                        let name = body["values"]["name"].clone();
                        rows_mut(&mut self.vault.page, &mut |each| {
                            if each["id"] == json!(row) && name.is_string() {
                                each["title"] = name.clone();
                                changed(each);
                            }
                        });
                    }
                    _ => {}
                }
                (200, self.vault.page())
            }
            _ => return None,
        })
    }
}
