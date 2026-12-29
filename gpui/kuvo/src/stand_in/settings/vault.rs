//! The stand-in's Vault (`kuvo/settings/vault`), as a box describes it (PROTOCOL.md, "A box's
//! settings", Vault; docs/architecture/vault-08.md): a fixed page in the 0.8 box's shape and words
//! (`vault.json`, written after the Rust box's `settings/vault.rs`: Website Sign-ins and SSH Keys,
//! each row's who line and exceptions), the checks its Add forms answered, and what's sent kept for
//! COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
//! tests. A pasted SSH key's check (`kuvo/vault/ssh-key/check`) and the 0.7 sign-ins' hand-over
//! (`kuvo/box/rehome`) answer as a test sets them. Show's
//! values (`kuvo/vault/items/<id>/values`) are made up here, never in the fixture: each read is kept
//! (`shown`), as the vault notes one. No vault logic is copied: an action changes only what a test
//! looks for (an answered ask goes, a renamed item shows its name, a deleted one goes).

use serde_json::{Value, json};

use super::{Settings, pages::stamped};
use kuvo_protocol::settings_pages::damaged::{self, Others, Rebuild};

/// What the real box answered: the section's line in `kuvo/settings`, its page, the page locked,
/// its form's checks, and its items' titles by row.
const FIXTURE: &str = include_str!("vault.json");

/// The Vault page as a box with keys, files, notes, import and export draws it (#5656), with the
/// drafts' made-up items: three items (`three`), twenty-four with a bot waiting and a token
/// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
/// refused (`many`), and nothing yet (`empty`). (The page above is an older computer's.)
const PAGES: &str = include_str!("vault-page.json");

#[derive(Clone, Debug)]
pub struct Vault {
    /// Its section is listed (tests that don't look at it leave it out).
    pub on: bool,
    /// Its vault is locked, as after its computer restarted.
    pub locked: bool,
    /// Its Vault is damaged: the computer it's on, and what can be done about it here.
    pub damaged: Option<(String, Rebuild)>,
    /// A rebuild fails, in the box's words.
    pub rebuild_fails: bool,
    page: Value,
    /// What was sent, in order: the row, the action, its values.
    pub sent: Vec<(String, String, Value)>,
    /// The values route read, in order: each item's id (Show).
    pub shown: Vec<String>,
    /// The values `…/check` was sent, in order.
    pub checked: Vec<Value>,
    /// The keys `kuvo/vault/ssh-key/check` was sent, in order.
    pub keys_checked: Vec<String>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// `kuvo/box/rehome`'s answer, where there's a move to say (the 0.7 sign-ins' hand-over).
    pub rehome: Option<Value>,
    /// What `POST kuvo/box/rehome` was sent, in order.
    pub rehome_sent: Vec<Value>,
    /// An item only another computer holds that isn't answering: its row, and the box's words
    /// refusing a change to it (#5646).
    pub unanswering: Option<(String, String)>,
    /// What the Vault's own routes were sent (import, export), in order: the route, and its body.
    pub calls: Vec<(String, Value)>,
}

impl Default for Vault {
    fn default() -> Vault {
        Vault { on: false, locked: false, damaged: None, rebuild_fails: false, page: fixture()["page"].clone(), sent: Vec::new(), shown: Vec::new(), checked: Vec::new(), keys_checked: Vec::new(), rehome: None, rehome_sent: Vec::new(), unanswering: None, calls: Vec::new() }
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
    /// `count` bots on three computers, wherever a sheet asks who may use something: one name is on
    /// two of them. `missing`: a computer hasn't said its bots yet.
    pub fn bots_on_three(&mut self, count: usize, missing: bool) {
        let names = ["Accounts", "Analytics", "Backups", "Bookkeeper", "Captain", "Deploys", "Design", "Digest", "Disk Cleaner", "Docs", "Finance", "Foreman",
            "Growth", "Helper Bot", "Helper Bot", "Herald", "Inbox", "Invoices", "Legal", "Marketing", "Mira", "Monitor", "Newsletter", "Payroll",
            "Release Manager", "Research", "Scout", "Security", "Support", "Translations", "Travel", "Watchman"];
        // (A few: among them the two that share a name.)
        let names = if count < names.len() { ["Disk Cleaner", "Foreman", "Helper Bot", "Helper Bot", "Scout", "Watchman"][..count].to_vec() } else { names.to_vec() };
        let twins = names.iter().position(|name| *name == "Helper Bot").unwrap_or(usize::MAX);
        let bots = names.iter().enumerate().map(|(at, name)| {
            let place = if at == twins || *name == "Disk Cleaner" { 0 } else if at == twins + 1 || *name == "Foreman" { 1 } else { at % 3 };
            let line = [(at == twins).then_some("This Mac"), Some("Mac mini"), Some("hetzner")][place];
            let mut bot = json!({"id":format!("bot_{at}"),"title":name,"face":{"bot":format!("bot_{at}"),"color":(["sky","mint","amber","pink","indigo"][at%5]),
                "shape":(["squircle","round","bloom","dome","loaf"][at%5]),"face":"calm"}});
            bot["place"] = json!(["This Mac", "Mac mini", "hetzner"][place]);
            if place > 0 { bot["elsewhere"] = json!(true); }
            if let Some(line) = line { bot["line"] = json!(line); }
            bot
        }).collect::<Vec<_>>();
        fn offer(value: &mut Value, bots: &[Value], missing: bool) {
            match value {
                Value::Array(list) => list.iter_mut().for_each(|each| offer(each, bots, missing)),
                Value::Object(fields) => {
                    if let Some(many) = fields.get_mut("many") {
                        many["choices"] = json!([]);
                        many["all"] = json!(true);
                        many["value"] = json!([]);
                        if missing { many["line"] = json!("Mac Studio hasn’t said yet which bots it has."); }
                    }
                    fields.values_mut().for_each(|each| offer(each, bots, missing));
                }
                _ => {}
            }
        }
        offer(&mut self.page, &bots, missing);
        self.page["bots"] = json!(bots);
        rows_mut(&mut self.page, &mut |row| {
            for action in row.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten().filter(|action| action["id"] == "who") {
                let Some(fields) = action["form"]["fields"].as_array_mut() else { continue };
                fields.retain(|field| !field["id"].as_str().is_some_and(|id| id.starts_with("bot-")));
                for (at, bot) in bots.iter().enumerate().rev() {
                    let value = if bot["title"] == "Foreman" { "own" } else if at == twins + 1 { "ask" } else { continue };
                    let mut field = json!({"id":format!("bot-{}", bot["id"].as_str().unwrap()),"title":bot["title"],"kind":"choice","value":value,"face":bot["face"],
                        "choices":[{"id":"own","title":"Without asking","verified":value!="own"},{"id":"ask","title":"Ask each time","verified":value=="no"},{"id":"no","title":"Remove"}]});
                    field["line"] = bot["place"].clone();
                    fields.insert(0, field);
                }
                action["form"]["rest"] = json!({"value":"no","choices":[{"id":"own","title":"Without asking","verified":true},{"id":"ask","title":"Ask each time","verified":true},{"id":"no","title":"Remove"}]});
            }
        });
    }

    /// What a bot may do with an item, changed from another computer: its form is at a new revision.
    pub fn access_changed(&mut self, item: &str, bot: &str, how: &str) {
        rows_mut(&mut self.page, &mut |row| {
            if row["id"] != item { return; }
            for action in row.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten().filter(|action| action["id"] == "who") {
                let form = &mut action["form"];
                form["revision"] = json!(format!("{bot}-{how}"));
                let Some(fields) = form["fields"].as_array_mut() else { continue };
                if how == "no" { fields.retain(|field| field["id"] != json!(format!("bot-{bot}"))); }
                for field in fields.iter_mut().filter(|field| field["id"] == json!(format!("bot-{bot}"))) { field["value"] = json!(how); }
            }
        });
    }

    /// A current access sheet. The default page still exercises an older computer's form.
    pub fn access_list(&mut self, count: usize, paused: bool) {
        self.on = true;
        let names = ["Kuvo Foreman", "VPS Manager", "Kuvo Watchman", "Growth", "boxbot",
            "Support", "Accounts", "Backups", "Analytics", "Release manager", "Design", "Translations"];
        let choice = |id: &str, title: &str, value: &str| json!({
            "id":id, "title":title, "kind":"choice", "value":value,
            "choices":[{"id":"own","title":"Without asking","verified":value!="own"},
                {"id":"ask","title":"Ask each time","verified":value=="no"},
                {"id":"no","title":"Remove"}]
        });
        let mut fields = Vec::new();
        for (i, name) in names.iter().enumerate() {
            let mode = if i >= count { "no" } else if i == 0 { "own" } else { "ask" };
            let mut bot = choice(&format!("bot-bot_{i}"), name, mode);
            bot["face"] = json!({"bot":format!("bot_{i}"),"color":(["indigo","mint","amber","pink","sky"][i%5]),
                "shape":(["squircle","dome","round","bloom","loaf"][i%5]),"face":"calm"});
            fields.push(bot);
        }
        if count > 0 {
            let mut project = choice("project-/work/kuvo-web","Agents in kuvo-web","ask");
            project["line"] = json!("/work/kuvo-web · mini-local");
            fields.push(project);
        }
        for (id, title, line) in [("bots","My bots","Includes future bots"), ("everyone","Every agent","Includes all bots and projects")] {
            let mut group = choice(id,title,"no");
            group["line"] = json!(line);
            fields.push(group);
        }
        fields.push(json!({"id":"paused","kind":"switch","title":"Pause access for all agents","value":paused,
            "line":"Offline computers pause when they reconnect."}));
        rows_mut(&mut self.page, &mut |row| {
            if row["title"] != "GitHub" { return; }
            row["line"] = json!("Sign-in · octo@example.com · github.com");
            row["tags"] = if count == 0 { json!(["Only you"]) } else { json!(["Asks first",format!("{count} bots, 1 project")]) };
            if paused { row["badge"] = json!({"words":"Paused","tone":"warning"}); }
            for action in row.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten().filter(|a| a["id"]=="who") {
                action["form"] = json!({"title":"Who can use GitHub?","accessTitle":"Add access to GitHub", "line":"Kuvo signs in on github.com without showing agents the password.",
                    "submit":"Save","fields":fields,"revision":"access1"});
            }
        });
    }

    /// The page as a box with keys, files, notes, import and export draws it: `three`, `many` or
    /// `empty` (#5656).
    pub fn drawn(&mut self, which: &str) {
        let pages: Value = serde_json::from_str(PAGES).expect("the Vault page fixture");
        self.page = pages[which].clone();
        self.on = true;
    }

    /// `count` more items in the drawn page's list (long names and addresses among them), as a
    /// vault of two hundred reads.
    pub fn with_items(&mut self, count: usize) {
        let page = &mut self.page;
        let Some(list) = page["groups"].as_array_mut().into_iter().flatten().flat_map(|group| group["rows"].as_array_mut().into_iter().flatten()).find(|row| row["id"] == json!("items")) else { return };
        let template = list["items"][0].clone();
        let items = list["items"].as_array_mut().expect("items");
        for n in 0..count {
            let mut item = template.clone();
            item["id"] = json!(format!("item-v_many{n:05}"));
            item["title"] = json!(if n == 0 { "A sign-in with a very long name that goes on past where the row has room for it".to_owned() } else { format!("Site {n:03}") });
            item["line"] = json!(if n == 0 { "a-very-long-subdomain.of-a-very-long-domain-name.example.com · someone.with.a.long.address@example.com".to_owned() } else { format!("site-{n}.example · user{n}@example.com") });
            items.push(item);
        }
        // A–Z, searched from ten and filtered from eight of two kinds or more, as the box says it.
        items.sort_by_key(|item| item["title"].as_str().unwrap_or_default().to_lowercase());
        let count = items.len();
        let kinds: Vec<String> = ["sign-ins", "api-keys", "ssh-keys", "files", "notes"].into_iter().filter(|kind| items.iter().any(|item| item["filter"] == json!(kind))).map(str::to_owned).collect();
        if count >= 10 {
            list["count"] = json!(count);
            list["search"] = json!({ "placeholder": "Search items…", "empty": "Nothing in the vault matches “{query}”." });
        }
        if count >= 8 && kinds.len() >= 2 {
            let titles = [("sign-ins", "Sign-ins"), ("api-keys", "API Keys"), ("ssh-keys", "SSH Keys"), ("files", "Files"), ("notes", "Notes")];
            let mut filters = vec![json!({ "id": "all", "title": "All" })];
            filters.extend(titles.iter().filter(|(id, _)| kinds.iter().any(|kind| kind == id)).map(|(id, title)| json!({ "id": id, "title": title })));
            list["filters"] = json!(filters);
        }
        changed(list);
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

    /// Each integration token's row with its own sheet, as a box that shows them in the Vault
    /// gives it. `here`: the key of the computer whose box this is, where the app asking is
    /// on it too; none for an app on another computer, which is given no value to read.
    pub fn token_sheets(&mut self, here: Option<&str>) {
        rows_mut(&mut self.page, &mut |row| {
            let Some(app) = row["integration"].as_str().map(str::to_owned) else { return };
            let title = row["title"].as_str().unwrap_or_default().to_owned();
            let line = row["line"].as_str().unwrap_or_default().to_owned();
            let computer = line.split(" · ").next().unwrap_or_default().to_owned();
            let sign_in = line.contains("Sign-in");
            let mut field = json!({ "id": "token", "title": if sign_in { "Sign-in" } else { "Token" }, "kind": "secret", "multi": true, "mono": true, "placeholder": "••••••••",
                "can": { "why": "Change or remove it in Marketplace." } });
            if sign_in {
                field["line"] = json!(format!("You signed in through {title}. It isn’t a token you entered, so it isn’t shown."));
            } else if here.is_some() && row["integrationComputer"].as_str() == here {
                field["shows"] = json!({ "route": format!("kuvo/vault/items/v_{app:0<10}/values"), "field": "token", "reason": format!("show the token for {title}") });
            } else {
                field["line"] = json!(format!("Kept on {computer}, so it can’t be shown here."));
            }
            row["actions"] = json!([{ "id": "show", "title": "Show…", "form": { "title": title, "line": format!("Kept on {computer}"), "submit": "Done", "fields": [field] } }]);
        });
    }

    /// The integration token's row `id` is signed out elsewhere: its row goes.
    pub fn token_signed_out(&mut self, id: &str) {
        self.take_out(id);
    }

    /// The integration token's row `id` is kept as another item now (`item`): signed out, and
    /// signed in again with another.
    pub fn token_kept_as(&mut self, id: &str, item: &str) {
        rows_mut(&mut self.page, &mut |row| {
            if row["id"] == json!(id) {
                changed(&mut row["actions"][0]["form"]);
                changed(row);
                row["actions"][0]["form"]["fields"][0]["shows"]["route"] = json!(format!("kuvo/vault/items/{item}/values"));
            }
        });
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

    /// Synthetic states of the shared topic, using the same forms as the regular fixture.
    pub fn topic(&mut self, state: &str) {
        self.drawn(match state {
            "many" => "many",
            "empty" => "empty",
            _ => "three",
        });
        match state {
            "locked" => self.locked = true,
            "detail" => self.access_list(2, false),
            "away" => {
                rows_mut(&mut self.page, &mut |row| {
                    if row["title"] == "GitHub" {
                        for action in row.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten() {
                            action["can"] = json!({"why":"studio-mini holds this and is away. It can be changed once it’s back."});
                        }
                    }
                });
            }
            _ => {}
        }
        self.page["notes"] = json!([]);
        rows_mut(&mut self.page, &mut |row| {
            if state == "waiting-bots" && row["id"] == "items" {
                for action in row["add"]["menu"].as_array_mut().unwrap() {
                    for field in action.get_mut("form").and_then(|f| f["fields"].as_array_mut()).into_iter().flatten() {
                        if field["id"] == "who" {
                            field.as_object_mut().unwrap().remove("many");
                            field["choices"].as_array_mut().unwrap().retain(|choice| choice["id"] != "some");
                        }
                    }
                }
            }
            if row["id"] == "pause" {
                row["value"] = json!(state == "paused");
            }
            if row["id"] == "activity" {
                row["folded"] = json!(true);
                row["line"] = json!("Mira used GitHub yesterday at 18:42.");
            }
            if row["id"].as_str().is_some_and(|id| id.starts_with("item-")) {
                row["aside"] = json!(match row["title"].as_str() {
                    Some("GitHub") => "Mira, Scout",
                    Some("GitHub Deploy Key") => "Everyone",
                    _ => "My bots",
                });
            }
        });
        let mut status = match state {
            "slow" => json!({"id":"activity-studio","kind":"status","title":"Activity on studio-mini","busy":"Reading…"}),
            "failed" => {
                json!({"id":"activity-studio","kind":"status","title":"Activity on studio-mini","tone":"warning","line":"The activity file couldn’t be opened."})
            }
            "asleep" => {
                json!({"id":"activity-studio","kind":"status","title":"Activity on studio-mini","line":"This computer isn’t answering. Its activity isn’t listed."})
            }
            "refused" => {
                json!({"id":"integration-notion-studio","kind":"open","integration":"notion","integrationComputer":"studio","title":"Notion refused Kuvo’s sign-in","line":"Agents can’t use it until you sign in again."})
            }
            _ => return,
        };
        status["revision"] = json!("sample");
        self.page["groups"].as_array_mut().unwrap().push(json!({"id":"details","rows":[status]}));
    }

    /// The Vault damaged, as `state` names it: how many of its items a rebuild leaves unavailable,
    /// and what the person's other computers can do about it.
    pub fn damage(&mut self, state: &str) {
        let others = |names: &[&str], on| Others { names: names.iter().map(|name| (*name).to_owned()).collect(), on };
        let here = |gone, back, others| Rebuild::Here { gone, back, others };
        self.rebuild_fails = state == "failed";
        let rebuild = match state {
            "one" => here(1, 0, others(&[], false)),
            "several" | "failed" | "narrow" => here(2, 0, others(&[], false)),
            "back" => here(0, 3, others(&["studio-mini"], true)),
            "back-asleep" => here(1, 3, others(&["studio-mini"], false)),
            "back-several" => here(2, 3, others(&["studio-mini", "devbox"], false)),
            "waits" => Rebuild::Waits(others(&["studio-mini"], true)),
            "asleep" => Rebuild::Waits(others(&["studio-mini"], false)),
            "elsewhere" => Rebuild::There,
            "updating" => Rebuild::Updating,
            "unchecked" => Rebuild::Unchecked,
            "never" => Rebuild::Never,
            _ => here(0, 0, others(&[], false)),
        };
        self.damaged = Some((if state == "elsewhere" { "studio-mini" } else { "this Mac" }.to_owned(), rebuild));
    }

    pub fn page(&self) -> Value {
        if let Some((computer, rebuild)) = &self.damaged {
            return stamped(kuvo_protocol::settings_pages::page("vault", "Vault", vec![damaged::vault(computer, rebuild)]));
        }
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

impl Vault {
    /// What the box says of an add sheet's values as they're typed (its words, not its logic): a
    /// name and a value are wanted (said only when a save is refused, `submit`), a file at most
    /// about 700 KB and not empty, and Only Some wants a bot; a file's name fills an empty name.
    fn checked_add(values: &Value, submit: bool) -> Value {
        let mut fields = Vec::new();
        let mut missing = Vec::new();
        let mut fill = None;
        let named = values["name"].as_str().is_some_and(|name| !name.trim().is_empty());
        let file = &values["file"];
        if !file.is_null() || values.get("file").is_some() {
            let size = file["size"].as_u64().or_else(|| file["data"].as_str().map(|data| (data.len() / 4 * 3) as u64));
            match size {
                None => missing.push(json!({ "id": "file", "words": "Choose the file.", "tone": "quiet" })),
                Some(size) if size > 700_000 => fields.push(json!({ "id": "file", "words": "That file is too big for the Vault (at most about 700 KB).", "tone": "warning" })),
                Some(0) => fields.push(json!({ "id": "file", "words": "That file is empty.", "tone": "warning" })),
                Some(_) => {}
            }
            if !named && let Some(name) = file["name"].as_str() {
                fill = Some(json!({ "name": name }));
            }
        }
        if !named && fill.is_none() {
            missing.push(json!({ "id": "name", "words": "Give it a name.", "tone": "quiet" }));
        }
        for secret in ["value", "text", "password"] {
            if let Some(typed) = values[secret].as_str() {
                if typed.is_empty() {
                    missing.push(json!({ "id": secret, "words": if secret == "text" { "What it says." } else { "Its value." }, "tone": "quiet" }));
                } else if typed.chars().count() < 4 {
                    fields.push(json!({ "id": secret, "words": "A value needs at least 4 characters, so Kuvo can hide it in what commands print.", "tone": "warning" }));
                }
            }
        }
        if values["who"] == json!("some") && values["bots"].as_array().is_none_or(Vec::is_empty) {
            fields.push(json!({ "id": "who", "words": "Pick the bots that can use it, or choose Nobody for Now.", "tone": "quiet" }));
        } else if values["who"] == json!("some") && values["onlyHere"] == json!(true) && values["bots"].as_array().is_some_and(|bots| bots.contains(&json!("bot_1"))) {
            fields.push(json!({ "id": "who", "words": "Foreman lives on Mac mini, so it can’t use what’s kept only here.", "tone": "warning" }));
        }
        let ready = fields.is_empty() && missing.is_empty();
        if submit {
            fields.extend(missing);
        }
        let mut checked = json!({ "fields": fields, "ready": ready });
        if let Some(fill) = fill {
            checked["values"] = fill;
        }
        checked
    }

    /// An item added from a sheet, at its place A–Z in the list.
    fn added(&mut self, action: &str, values: &Value) {
        let name = values["name"].as_str().filter(|name| !name.is_empty()).or_else(|| values["file"]["name"].as_str()).unwrap_or("Item").to_owned();
        let (icon, filter, line) = match action {
            "add-login" => ("globe", "sign-ins", values["site"].as_str().unwrap_or_default().to_owned()),
            "add-ssh" => ("terminal-window", "ssh-keys", "SSH key".to_owned()),
            "add-file" => ("file", "files", values["file"]["name"].as_str().unwrap_or_default().to_owned()),
            "add-note" => ("note", "notes", "Secret note".to_owned()),
            _ => ("key", "api-keys", "API key".to_owned()),
        };
        let mut tags = Vec::new();
        match values["who"].as_str() {
            Some("nobody") => tags.push("Only you".to_owned()),
            Some("some") => tags.push(match values["bots"].as_array().map(Vec::len).unwrap_or_default() { 1 => "1 bot".to_owned(), count => format!("{count} bots") }),
            _ => {}
        }
        if values["onlyHere"] == json!(true) {
            tags.push("Only on This Mac".into());
        }
        let id = format!("item-v_added{:05}", self.sent.len());
        let row = json!({ "id": id, "title": name, "line": line, "kind": "actions", "icon": icon, "filter": filter, "tags": tags, "revision": format!("r-{id}"),
            "actions": [{ "id": "delete", "title": "Delete…", "style": "destructive", "confirm": { "title": format!("Delete “{name}” from the vault?"), "body": "Agents can’t use it any more.", "button": "Delete" } }] });
        rows_mut(&mut self.page, &mut |list| {
            if list["id"] == json!("items") && let Some(items) = list.get_mut("items").and_then(Value::as_array_mut) {
                let at = items.iter().position(|item| item["title"].as_str().unwrap_or_default().to_lowercase() > name.to_lowercase()).unwrap_or(items.len());
                items.insert(at, row.clone());
                changed(list);
            }
        });
    }

    /// The Vault's own routes (import, export), answered on this computer as the box does, with
    /// made-up items; nothing is read or written on disk.
    fn own_routes(&mut self, method: &str, segments: &[&str], body: &Value) -> (u16, Value) {
        let route = segments.join("/");
        self.calls.push((format!("{method} {route}"), body.clone()));
        let path = body["path"].as_str().unwrap_or_default();
        match (method, &segments[2..]) {
            ("POST", ["import", "read"]) if path.contains("encrypted") => (400, json!({ "message": "This Bitwarden or Vaultwarden export is encrypted; export an unencrypted .json or .csv file instead.", "code": "encrypted_export", "source": "bitwarden", "sourceName": "Bitwarden",
                "help": { "title": "How to export one from Bitwarden", "line": "Open Tools › Export Vault, choose .json (not .json (Encrypted)), and export again. Kuvo will offer to trash the file right after importing." } })),
            ("POST", ["import", "read"]) if path.contains("broken") => (400, json!({ "message": "That file isn’t an export Kuvo can read: Bitwarden, Vaultwarden, 1Password or Proton Pass.", "code": "unsupported_format" })),
            // (Bitwarden's JSON, as Kuvo's own Export writes it: each kind, and what's like another.)
            ("POST", ["import", "read"]) if path.contains("bitwarden-export") => {
                let item = |id: &str, name: &str, kind: &str, more: Value| {
                    let mut item = json!({ "id": id, "name": name, "kind": kind, "sites": [], "alreadyInVault": false, "duplicateInFile": false });
                    for (key, value) in more.as_object().into_iter().flatten() {
                        item[key] = value.clone();
                    }
                    item
                };
                let items = [
                    item("i_github", "GitHub", "login", json!({ "site": "github.com", "sites": ["github.com"], "username": "octo@example.com", "alreadyInVault": true, "signInOnly": true, "credentialConflict": false })),
                    item("i_gitlab", "GitLab", "login", json!({ "site": "gitlab.com", "sites": ["gitlab.com"], "username": "octo@example.com", "signInOnly": false, "credentialConflict": false })),
                    item("i_github2", "GitHub (work)", "login", json!({ "site": "github.com", "sites": ["github.com"], "username": "octo@example.com", "signInOnly": true, "credentialConflict": true })),
                    item("i_openai", "OpenAI", "key", json!({ "sourceKind": "api-key", "nameConflict": true })),
                    item("i_deploy", "Deploy Key", "key", json!({ "sourceKind": "ssh-key", "nameConflict": false })),
                    item("i_recovery", "GitHub Recovery Codes", "note", json!({ "sourceKind": "secure-note", "readable": false, "nameConflict": false })),
                    item("i_contact", "App Review Contact", "note", json!({ "sourceKind": "secure-note", "readable": true, "nameConflict": false })),
                    item("i_card", "Company Card", "note", json!({ "sourceKind": "card", "readable": false, "nameConflict": false })),
                ];
                (200, json!({ "token": "t_import0002", "source": "bitwarden", "sourceName": "Bitwarden", "format": "json", "items": items, "skipped": { "cards": 0, "identities": 0, "notes": 0, "other": 0, "archivedOrTrashed": 0, "total": 0 }, "leftOutFields": { "totp": 0, "notes": 0, "customFields": 0, "other": 2 } }))
            }
            ("POST", ["import", "read"]) => {
                let named = [("i_cloudflare", "Cloudflare", "dash.cloudflare.com", "ops@acme.dev", false), ("i_figma", "Figma", "figma.com", "design@acme.dev", false), ("i_github", "GitHub", "github.com", "octo@example.com", true), ("i_gitlab", "GitLab", "gitlab.com", "octo@example.com", false), ("i_linear", "Linear", "linear.app", "ops@acme.dev", false), ("i_namecheap", "Namecheap", "namecheap.com", "domains@acme.dev", false), ("i_oldstaging", "Old Staging", "staging.acme.internal", "admin", false), ("i_posthog", "PostHog", "us.posthog.com", "ops@acme.dev", false), ("i_stripe", "Stripe", "dashboard.stripe.com", "billing@acme.dev", false)];
                let mut items: Vec<Value> = named.iter().map(|(id, name, site, user, already)| json!({ "id": id, "name": name, "site": site, "sites": [site], "username": user, "alreadyInVault": already, "duplicateInFile": false })).collect();
                for n in 0..205 {
                    items.push(json!({ "id": format!("i_more{n:03}"), "name": format!("Tool {n:03}"), "site": format!("tool-{n}.example"), "sites": [format!("tool-{n}.example")], "username": "ops@acme.dev", "alreadyInVault": false, "duplicateInFile": false }));
                }
                (200, json!({ "token": "t_import0001", "source": "1password", "sourceName": "1Password", "format": "1pux", "items": items, "skipped": { "cards": 12, "identities": 6, "notes": 0, "other": 0, "archivedOrTrashed": 0, "total": 18 }, "leftOutFields": { "totp": 0, "notes": 0, "customFields": 0 } }))
            }
            ("POST", ["import", "add"]) => {
                let ids: Vec<&str> = body["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                let added: Vec<Value> = ids.iter().filter(|id| **id != "i_oldstaging").map(|id| json!({ "sourceId": id, "id": format!("v_{}", id.trim_start_matches("i_")), "name": id.trim_start_matches("i_"), "site": "example.com" })).collect();
                let failed: Vec<Value> = ids.iter().filter(|id| **id == "i_oldstaging").map(|id| json!({ "sourceId": id, "name": "Old Staging", "reason": "Old Staging has no password in it." })).collect();
                (200, json!({ "added": added, "failed": failed }))
            }
            ("POST", ["import", "forget"]) => (200, json!({})),
            ("POST", ["export"]) if path.contains("exists") => (409, json!({ "message": "That file already exists. Choose a new name." })),
            ("POST", ["export"]) => (200, json!({ "path": path, "items": 17, "excluded": [
                { "name": "staging.env", "reason": "Files are not included in this format" },
                { "name": "GitHub (Kuvo)", "reason": "Integration token" },
            ] })),
            _ => refused(404, ""),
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
                refused(400, "This key has a passphrase: Kuvo's agent uses keys without one (ssh-keygen -p takes it off a copy).")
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
            let fields = ["password", "value", "text", "issuer_id", "token"];
            self.vault.shown.push(id.clone());
            return Some((200, json!({ "values": fields.iter().map(|field| (field.to_string(), json!(made_up(&id, field)))).collect::<serde_json::Map<_, _>>() })));
        }
        if let ["kuvo", "vault", "import" | "export", ..] = segments {
            return Some(self.vault.own_routes(method, segments, body));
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
                let menu = at.get("add").and_then(|add| add["menu"].as_array()).into_iter().flatten();
                let offered = at["actions"].as_array().into_iter().flatten().chain(at.get("add")).chain(menu).find(|each| each["id"] == json!(action)).cloned();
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
                    if action.starts_with("add-") || (row.starts_with("ask-") && *action == "give") {
                        return Some((200, Vault::checked_add(values, false)));
                    }
                    let key = if values["name"].as_str().is_none_or(str::is_empty) { "items/add" } else if values["password"].as_str().is_some_and(|typed| typed.chars().count() < 4) { "items/add/short" } else { "items/add/ready" };
                    return Some((200, if *row == "items" { checks[key].clone() } else { json!({ "fields": [], "ready": true }) }));
                }
                if let Some((_, words)) = self.vault.unanswering.as_ref().filter(|(held, _)| held == row && matches!(*action, "edit" | "delete")) {
                    return Some(refused(503, words));
                }
                self.vault.sent.push((row.to_string(), action.to_string(), body["values"].clone()));
                let row = row.to_string();
                if action.starts_with("add-") || (row.starts_with("ask-") && *action == "give") {
                    let checked = Vault::checked_add(&body["values"], true);
                    if checked["ready"] != json!(true) {
                        let words = checked["fields"][0]["words"].as_str().unwrap_or("Fill in what it needs first.").to_owned();
                        return Some((400, json!({ "message": words, "fields": checked["fields"] })));
                    }
                    self.vault.added(action, &body["values"]);
                }
                match *action {
                    damaged::REBUILD if self.vault.rebuild_fails => return Some(refused(500, "The Vault couldn’t be rebuilt. Try again in a moment.")),
                    damaged::REBUILD => self.vault.damaged = None,
                    "delete" | "no" | "once" | "always" | "give" | "go-on" => self.vault.take_out(&row),
                    "edit" => {
                        let values = body["values"].clone();
                        rows_mut(&mut self.vault.page, &mut |each| {
                            if each["id"] != json!(row) {
                                return;
                            }
                            if values["name"].is_string() {
                                each["title"] = values["name"].clone();
                            }
                            // (Its sheet shows what was saved, as a box's does: a secret's never.)
                            for edit in each["actions"].as_array_mut().into_iter().flatten().filter(|each| each["id"] == json!("edit")) {
                                for field in edit["form"]["fields"].as_array_mut().into_iter().flatten() {
                                    let id = field["id"].as_str().unwrap_or_default().to_owned();
                                    if field["kind"] != json!("secret") && values[&id].is_string() {
                                        field["value"] = values[&id].clone();
                                    }
                                }
                                if let Some(revision) = edit["form"]["revision"].as_str().map(str::to_owned) {
                                    edit["form"]["revision"] = json!(format!("{revision}~"));
                                }
                            }
                            changed(each);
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
