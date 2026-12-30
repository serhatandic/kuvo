//! The stand-in's settings as a box describes them (PROTOCOL.md, "A box's settings"): its
//! sections, each one's page made from the same state its older routes answer from, a row changed
//! from the revision it was read at, and what a row offers done. As a box does, it words every
//! row, says what can't be changed here and why, and turns a stale change down with the page.

use std::hash::{Hash, Hasher};

use kuvo_protocol::settings_pages::clock::{self, OWN_CLOCK};
use kuvo_protocol::settings_pages::computer::{self, AtScreen, Computer};
use kuvo_protocol::settings_pages::{advanced, browser, damaged, everywhere, instructions, models, new_sessions, sections};
use serde_json::{Value, json};

use super::Settings;

/// What Advanced's Diagnostics row copies here.
pub const DIAGNOSTICS: &str = "Kuvo 1.4.0\nMac · macos aarch64\nBox: Rust, 212 features\nEngine: running\nSetup: the main computer of 3";
/// The zone its own clock is in.
const OWN_ZONE: &str = "Europe/Istanbul";

/// A row with its revision: a hash of what it is and whether it can be changed, never its words.
pub(super) fn row(mut row: Value) -> Value {
    let ids = |list: &Value| -> Vec<Value> { list.as_array().map(|list| list.iter().map(|each| each["id"].clone()).collect()).unwrap_or_default() };
    let items: Vec<Value> = row["items"].as_array().map(|items| items.iter().map(|item| item["revision"].clone()).collect()).unwrap_or_default();
    let can = row.get("can").map(|can| can == &json!(true));
    let what = json!([row["id"], row["kind"], row["value"], row["set"], can, ids(&row["choices"]), ids(&row["actions"]), items]).to_string();
    row["revision"] = json!(hashed(&what));
    row
}

pub(super) fn hashed(what: &str) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    what.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn refused(status: u16, message: &str) -> (u16, Value) {
    (status, json!({ "message": message }))
}

impl Settings {
    /// What a search finds on its pages, as a box finds it (`kuvo/settings?q=`, the box's
    /// `settings/search.rs`): a section by its own words; then each row and list item with every
    /// word in its own title and line, or in them with its card's and page's titles (at least one
    /// in its own).
    fn found(&self, sections: &Value, query: &str, name: &str, here: bool) -> Vec<Value> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let has_all = |text: &str| !words.is_empty() && words.iter().all(|word| text.to_lowercase().contains(word.as_str()));
        let said = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let row_found = |row: &Value, around: &str| {
            let keywords = row["keywords"].as_array().into_iter().flatten().map(said).collect::<Vec<_>>().join(" ");
            let own = format!("{} {} {keywords}", said(&row["title"]), said(&row["line"])).to_lowercase();
            !own.trim().is_empty() && words.iter().any(|word| own.contains(word.as_str())) && has_all(&format!("{own} {around}"))
        };
        let mut found = Vec::new();
        for section in sections.as_array().into_iter().flatten().filter(|section| !["archived", "skills", "mcp"].contains(&section["id"].as_str().unwrap_or_default())) {
            let id = said(&section["id"]);
            let keywords = section["keywords"].as_array().into_iter().flatten().map(said).collect::<Vec<_>>().join(" ");
            if has_all(&format!("{} {} {keywords}", said(&section["title"]), said(&section["line"]))) {
                found.push(json!({ "section": id, "title": section["title"], "line": section["line"] }));
            }
            let Some(page) = self.page(&id, name, here) else { continue };
            for group in page["groups"].as_array().into_iter().flatten() {
                let around = format!("{} {}", said(&section["title"]), said(&group["title"]));
                for row in group["rows"].as_array().into_iter().flatten() {
                    let list = format!("{around} {}", said(&row["title"]));
                    let items = row["items"].as_array().into_iter().flatten().map(|item| (item, list.as_str()));
                    for (each, around) in std::iter::once((row, around.as_str())).chain(items) {
                        if row_found(each, around) {
                            let title = [said(&each["title"]), said(&group["title"]), said(&section["title"])].into_iter().find(|title| !title.is_empty()).unwrap_or_else(|| id.clone());
                            let mut one = json!({ "section": id, "row": each["id"], "title": title, "line": each["line"], "group": group["title"] });
                            one.as_object_mut().expect("an object").retain(|_, value| !value.is_null() && value != &json!(""));
                            found.push(one);
                        }
                    }
                }
            }
        }
        found
    }

    /// Its answer to one of `kuvo/settings`' routes; `name` the computer's, `here` whether the
    /// app asking runs beside it.
    pub(super) fn pages_answer(&mut self, method: &str, segments: &[&str], search: Option<&str>, body: &Value, name: &str, here: bool) -> Option<(u16, Value)> {
        let ["kuvo", "settings", rest @ ..] = segments else { return None };
        if let Some(answer) = self.agents_answer(method, rest, body) {
            return Some(answer);
        }
        Some(match (method, rest) {
            ("GET", []) if self.pages_down => refused(503, "Kuvo on this computer isn’t answering."),
            ("GET", []) => {
                let mut sections = self.sections(name, here);
                if let Some(listed) = sections.as_array_mut() {
                    // (Each with its line and the words it's found by, where a test's says none.)
                    for section in listed.iter_mut() {
                        for (name, none) in [("line", json!("")), ("keywords", json!([]))] {
                            if section.get(name).is_none() {
                                section[name] = none;
                            }
                        }
                    }
                }
                match search {
                    Some(query) => {
                        let found = self.found(&sections, query, name, here);
                        (200, json!({ "sections": sections, "found": found }))
                    }
                    None => (200, json!({ "sections": sections })),
                }
            }
            ("GET", [section]) | ("GET", [section, "events"]) => match self.page(section, name, here) {
                Some(page) => (200, page),
                None => refused(404, "This computer has no settings by that name."),
            },
            ("PATCH", [section]) => {
                let (Some(id), Some(was)) = (body["row"].as_str(), body["was"].as_str()) else { return Some(refused(400, "Say which row, and the revision it was read at.")) };
                let Some(page) = self.page(section, name, here) else { return Some(refused(404, "This computer has no settings by that name.")) };
                let Some(at) = find(&page, id) else { return Some(refused(404, "That isn’t on this page now.")) };
                if let Some(why) = at["can"]["why"].as_str() {
                    return Some(refused(403, why));
                }
                if at["revision"] != json!(was) {
                    return Some((409, json!({ "message": changed_since(name, here), "page": page })));
                }
                if let Some(refusal) = self.change(section, &at, &body["value"]) {
                    return Some(refusal);
                }
                (200, self.page(section, name, here)?)
            }
            ("POST", [section, id, action, "check"]) => {
                let page = self.page(section, name, here)?;
                let at = find(&page, id)?;
                let offered = at["actions"].as_array().into_iter().flatten().chain(at.get("add"));
                if !offered.into_iter().any(|each| each["id"] == json!(action) && each.get("form").is_some()) {
                    return Some(refused(404, "That isn’t offered now."));
                }
                if *section == "permissions" {
                    return Some((200, super::permissions::Permissions::check(&body["values"])));
                }
                // Fixed empty-form response: section validation is tested on the service. (Storage's
                // only form is a question, with nothing to fill in.)
                (200, json!({"ready": *section == "storage", "fields": []}))
            }
            ("POST", [section, id, action]) => {
                let Some(page) = self.page(section, name, here) else { return Some(refused(404, "This computer has no settings by that name.")) };
                let Some(at) = find(&page, id) else { return Some(refused(404, "That isn’t on this page now.")) };
                let Some(offered) = at["actions"].as_array().into_iter().flatten().flat_map(|each| std::iter::once(each).chain(each["menu"].as_array().into_iter().flatten())).chain(at.get("add")).find(|each| each["id"] == json!(action)) else { return Some(refused(404, "That isn’t offered now.")) };
                if let Some(why) = offered["can"]["why"].as_str() {
                    return Some(refused(403, why));
                }
                if offered.get("opens").is_some() {
                    return Some(refused(400, "The app opens that itself."));
                }
                if !body["was"].is_string() {
                    return Some(refused(400, "Say the revision it was read at."));
                }
                if offered["form"].get("revision").unwrap_or(&at["revision"]) != &body["was"] {
                    return Some((409, json!({ "message": changed_since(name, here), "page": page })));
                }
                if *section == "advanced" && *id == "logs-folder" && *action == "show" {
                    let mut page = page;
                    page["diagnosticLogs"] = json!(format!("serve.log\n09:12:04  {name} connected to the relay\n09:12:05  Settings ready\n\nkeeper.log\n09:12:01  Started Kuvo\n\nkeeper-updates.log\n09:12:07  Kuvo is up to date\n"));
                    return Some((200, page));
                }
                if id.starts_with("allows-") && action.starts_with("open-") && self.computer.nobody_at_screen {
                    // (A refused retry leaves no earlier open to be said.)
                    self.computer.opened_panes.retain(|opened| Some(opened.as_str()) != action.strip_prefix("open-"));
                    return Some(refused(409, &computer::nobody_at(name)));
                }
                match *section {
                    _ if *action == damaged::OVER => {
                        if let Some(why) = &self.permissions.unsaved {
                            return Some(refused(500, why));
                        }
                        self.damaged = false;
                    }
                    "updates" => self.updates.act(id, action),
                    "permissions" => {
                        if let Some(why) = &self.permissions.unsaved {
                            return Some(refused(400, why));
                        }
                        if let Err(refusal) = self.permissions.act(&self.approval, id, action, &body["values"]) {
                            return Some(refusal);
                        }
                    }
                    _ => self.act(id, action),
                }
                (200, self.page(section, name, here)?)
            }
            _ => return None,
        })
    }

    /// Its sections as the box lists them (`kuvo_protocol::settings_pages::sections`), in its
    /// order: those it has pages for, This Computer's titled for who asks ("This Mac" to the app
    /// beside it); then a test's own.
    fn sections(&self, name: &str, here: bool) -> Value {
        let mut has = vec!["clock", "instructions", "activity", "new-sessions", "models", "permissions", "browser", "computer", "updates"];
        if self.agent_settings.on {
            has.push("agents");
        }
        if self.vault.on {
            has.push("vault");
        }
        if self.every_account.is_some() {
            has.push("every-account");
        }
        has.push("advanced");
        let added = |id: &str| self.more_sections.iter().find(|(section, _)| section["id"] == json!(id)).map(|(section, _)| section.clone());
        let mut sections: Vec<Value> = sections::listed()
            .filter_map(|section| match section.id {
                "computer" => Some(section.listed(if here { "This Mac" } else { name })),
                id if has.contains(&id) => Some(section.listed(section.title)),
                id => added(id),
            })
            .collect();
        sections.extend(self.more_sections.iter().filter(|(section, _)| !sections::listed().any(|listed| section["id"] == json!(listed.id))).map(|(section, _)| section.clone()));
        Value::Array(sections)
    }

    /// This computer's page, as its box describes it (`kuvo_protocol::settings_pages::computer`),
    /// from how the stand-in's computer stands: a Mac's own where the app asking runs beside it.
    fn computer_page(&self, name: &str, here: bool) -> Value {
        let at = &self.computer;
        // (A Mac's box keeps its Mac awake while agents work; a machine's says nothing of it.)
        let mut work = if here { json!({ "keepsAwake": at.keeps_awake, "awakeNow": false }) } else { json!({}) };
        if here && at.battery {
            work["awakeOnBattery"] = json!(at.awake_on_battery);
        }
        let permissions = at.permissions.said();
        let mut page = computer::page(&Computer {
            title: if here { "This Mac" } else { name },
            name,
            here,
            disk: at.disk,
            done_with: at.done_with,
            others: (!at.alone).then_some(Ok(self.approval.other_computers)),
            work: Some(&work),
            permissions: Some(&permissions),
            // (Asked from elsewhere, that Mac opens a pane on its own screen.)
            screen: (!here).then_some(if at.nobody_at_screen { AtScreen::Nobody } else { AtScreen::You }),
            opened: &at.opened_panes,
            idle: at.idle,
            browser: at.browser,
            rented: at.rented,
        });
        if !self.everywhere.before.is_empty() {
            let said = everywhere::before(if here { "This Mac" } else { name }, &self.everywhere.before);
            page["groups"].as_array_mut().expect("a list").insert(0, said);
        }
        stamped(page)
    }

    /// What each computer that's away keeps for itself, as this one has it.
    fn away_page(&self) -> Value {
        let groups: Vec<Value> = self.everywhere.aways.iter().map(|away| {
            let rows: Vec<Value> = [away.keeps_awake.and_then(|on| computer::awake(Some(&json!({ "keepsAwake": on })))), Some(computer::others(Ok(away.other_computers)))].into_iter().flatten().map(|mut row| {
                let id = row["id"].as_str().unwrap_or_default().to_owned();
                row["id"] = json!(format!("{id}:{}", away.key));
                if away.waiting.contains(&id) {
                    everywhere::saved_for(&mut row, &away.name);
                }
                row
            }).collect();
            json!({ "id": away.key, "title": away.name, "rows": rows })
        }).collect();
        stamped(json!({ "id": "away", "title": "Computers That Are Away", "groups": groups }))
    }

    fn page(&self, section: &str, name: &str, here: bool) -> Option<Value> {
        self.described(section, name, here).map(|mut page| {
            self.everywhere_said(section, &mut page);
            page
        })
    }

    /// What's said on `page` of the choices that count on every computer.
    pub(super) fn everywhere_said(&self, section: &str, page: &mut Value) {
        let said = &self.everywhere;
        for row in kuvo_protocol::settings_pages::rows_mut(page) {
            let Some(id) = row["id"].as_str().map(str::to_owned) else { continue };
            if let Some((main, updates)) = said.waits.get(&id) {
                everywhere::waits(row, main, *updates);
            } else if let Some((who, when, was)) = said.changed.get(&id).filter(|(_, _, was)| *was != row["value"]) {
                let words = everywhere::value_words(row, was);
                everywhere::changed(row, who, when, words.as_deref(), Some(was.clone()), None);
                row.as_object_mut().expect("a row").remove("line");
            }
            if let Some(cant) = said.cant.get(&id) {
                row["line"] = json!(cant);
            }
            for choice in row.get_mut("choices").and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(place) = choice["id"].as_str().and_then(|id| said.places.get(id)) {
                    choice["place"] = json!(place);
                }
            }
        }
        let theirs = match section {
            "permissions" => "permissions",
            "models" | "new-sessions" | "agents" | "browser" => "choices",
            _ => return,
        };
        let names: Vec<&str> = said.older.iter().map(String::as_str).collect();
        if let Some(note) = everywhere::older(&names, theirs) {
            match page["notes"].as_array_mut() {
                Some(notes) => notes.push(note),
                None => page["notes"] = json!([note]),
            }
        }
    }

    fn described(&self, section: &str, name: &str, here: bool) -> Option<Value> {
        match section {
            "clock" => Some(self.clock(name)),
            "instructions" => Some(self.instructions_page()),
            "new-sessions" | "models" => Some(self.choices_page(section, None)),
            "advanced" => Some(Self::advanced_page()),
            "permissions" if self.damaged => Some(self.damaged_page(section, "Permissions")),
            "permissions" => Some(stamped(self.permissions.page(&self.approval))),
            "away" => Some(self.away_page()),
            "browser" => Some(self.browser_page()),
            "updates" => Some(self.updates.page()),
            "computer" => Some(self.computer_page(name, here)),
            "activity" => Some(json!({ "id": "activity", "title": "Activity Card", "groups": [self.activity_card()] })),
            other => self.more_sections.iter().find(|(section, _)| section["id"] == json!(other)).map(|(_, page)| stamped(page.clone())),
        }
    }

    /// The activity card's switches, as a box describes them (`kuvo_protocol::settings_pages::activity`).
    fn activity_card(&self) -> Value {
        let mut card = kuvo_protocol::settings_pages::activity::group(|id| self.activity_card.get(id).copied());
        for each in card["rows"].as_array_mut().into_iter().flatten() {
            *each = row(each.take());
        }
        card
    }

    /// As a box describes it (`kuvo_protocol::settings_pages::instructions`): one text, setup-wide.
    fn instructions_page(&self) -> Value {
        stamped(instructions::page(&self.instructions))
    }

    /// A page read from the settings while they can't be read (`kuvo_protocol::settings_pages::damaged`).
    pub(super) fn damaged_page(&self, id: &str, title: &str) -> Value {
        let file = "/Users/sam/.kuvo-code/box/settings.db";
        let over = damaged::Over { back: !self.only_copy, others: !self.only_copy, work: false, mac: true, full: false, all: true };
        let card = damaged::settings("this Mac", file, Some(format!("file://{file}")), Some(over));
        stamped(kuvo_protocol::settings_pages::page(id, title, vec![damaged::card(&card)]))
    }

    /// As a box describes it (`kuvo_protocol::settings_pages::advanced`): logs and diagnostics.
    fn advanced_page() -> Value {
        stamped(advanced::page(&advanced::Advanced { diagnostics: DIAGNOSTICS, logs_denied: None }))
    }

    /// New Sessions and While You Work, as a box describes them (`kuvo_protocol::settings_pages`), from
    /// the settings and the models offered (none: they couldn't be read).
    pub(super) fn choices_page(&self, section: &str, offered: Option<&Value>) -> Value {
        if self.damaged {
            return self.damaged_page(section, section);
        }
        if section == "new-sessions" {
            return stamped(new_sessions::page(&self.config, offered, self.new_thinking.as_deref()));
        }
        let (days, merged) = (self.archive.get("autoArchiveDays").and_then(Value::as_u64), self.archive.get("autoArchiveMerged") == Some(&json!(true)));
        stamped(models::page(&models::Facts {
            config: &self.config,
            offered,
            suggests: !self.no_suggestions,
            bots: Some(!self.bots_not_suggested),
            archive: (!self.archive_unread).then_some(models::Archive { days, merged }),
            subagents: if self.agent_settings.on { self.agent_settings.facts.listed() } else { Vec::new() },
        }))
    }

    /// A change on either, kept where a box keeps it.
    pub(super) fn choose(&mut self, row: &str, value: &Value) {
        match row {
            new_sessions::LEVEL => self.new_thinking = value.as_str().filter(|level| *level != new_sessions::AUTOMATIC).map(str::to_owned),
            new_sessions::PREFIX => self.config["branch_prefix"] = json!(new_sessions::clean_prefix(value.as_str().unwrap_or_default())),
            models::BOTS => self.bots_not_suggested = value == &json!(false),
            models::ARCHIVE => if let Some(picked) = value.as_str().and_then(models::Archive::picked) {
                self.archive.insert("autoArchiveDays".into(), json!(picked.days));
                self.archive.insert("autoArchiveMerged".into(), json!(picked.merged));
            },
            row if let Some(level) = models::level(row) => {
                if let Some(kept) = value.as_str().and_then(|picked| level.kept(&self.config, picked)) {
                    self.config[level.key] = kept;
                }
            }
            row => if let Some(setting) = models::setting(row) {
                self.config[setting.key] = if value == models::AUTOMATIC { Value::Null } else { value.clone() };
            },
        }
    }

    /// As a box describes it (`kuvo_protocol::settings_pages::clock`): the zone set, else its own
    /// clock's (its offset not known here).
    fn clock(&self, name: &str) -> Value {
        stamped(clock::page(&clock::Clock { name, zone: self.zone.as_deref().unwrap_or(OWN_ZONE), set: self.zone.is_some(), missing_rules: false }))
    }

    fn browser_page(&self) -> Value {
        stamped(browser::page(&self.browser))
    }

    /// A row's change, kept as its older route keeps it; a refusal where the value doesn't fit.
    fn change(&mut self, section: &str, at: &Value, value: &Value) -> Option<(u16, Value)> {
        let id = at["id"].as_str().unwrap_or_default();
        let fits_choice = || at["choices"].as_array().is_some_and(|choices| choices.iter().any(|choice| &choice["id"] == value));
        match (section, id) {
            ("clock", "time-zone") => {
                if !fits_choice() {
                    return Some(refused(400, "That isn’t a time zone this computer knows."));
                }
                if value != &json!(OWN_CLOCK) {
                    self.zone = value.as_str().map(str::to_owned);
                }
            }
            ("permissions", id) => {
                if !fits_choice() {
                    return Some(refused(400, "Pick one of its choices."));
                }
                if let Some(why) = &self.permissions.unsaved {
                    return Some(refused(400, why));
                }
                self.permissions.change(&mut self.approval, id, value.as_str().unwrap_or_default());
            }
            ("instructions", "instructions") => match value.as_str() {
                Some(text) if text.trim().chars().count() <= 20_000 => self.instructions = text.trim().to_owned(),
                Some(_) => return Some(refused(400, "They're too long: keep them under 20,000 characters.")),
                None => return Some(refused(400, "Give them as text.")),
            },
            ("computer", "other-computers") => match value.as_bool() {
                Some(allowed) => self.approval.other_computers = allowed,
                None => return Some(refused(400, "A switch is on or off.")),
            },
            ("browser", "search-engine") => {
                if !fits_choice() {
                    return Some(refused(400, "That isn’t a search engine the browser knows."));
                }
                self.browser["searchEngine"] = value.clone();
            }
            ("away", id) => {
                let (row, key) = id.split_once(':').unwrap_or_default();
                let (Some(on), Some(away)) = (value.as_bool(), self.everywhere.aways.iter_mut().find(|away| away.key == key)) else { return Some(refused(400, "A switch is on or off.")) };
                if row == "keep-awake" { away.keeps_awake = Some(on) } else { away.other_computers = on }
                if !away.waiting.iter().any(|waiting| waiting == row) {
                    away.waiting.push(row.to_owned());
                }
            }
            ("computer", "keep-awake") => match (value.as_bool(), computer::AWAKE.iter().find(|(id, ..)| value == id)) {
                (Some(on), _) => self.computer.keeps_awake = on,
                (None, Some((_, _, on, battery))) => {
                    self.computer.keeps_awake = *on;
                    if *on {
                        self.computer.awake_on_battery = *battery;
                    }
                }
                (None, None) => return Some(refused(400, "Pick one of its choices.")),
            },
            ("updates", id) => if !self.updates.choose(id, value) {
                return Some(refused(400, "Pick one of its choices."));
            },
            ("activity" | "conversations", card) if card.starts_with("activity-") => match value.as_bool() {
                Some(on) => {
                    self.activity_card.insert(card["activity-".len()..].to_owned(), on);
                }
                None => return Some(refused(400, "Send true or false.")),
            },
            ("browser", "offers") => {
                if !value.is_boolean() {
                    return Some(refused(400, "A switch is on or off."));
                }
                self.browser["offersToSave"] = value.clone();
            }
            // A section a test added: the value is kept as it's given (a secret's, only that one is set).
            _ => self.set_added(section, id, value),
        }
        None
    }

    /// A row's value on a section a test added.
    pub(in crate::stand_in) fn set_added(&mut self, section: &str, id: &str, value: &Value) {
        let pages = self.more_sections.iter_mut().map(|(_, page)| page).filter(|page| page["id"] == json!(section));
        for each in pages.flat_map(kuvo_protocol::settings_pages::rows_mut).filter(|each| each["id"] == json!(id)) {
            if each["kind"] == json!("secret") {
                each["set"] = json!(!value.is_null());
            } else {
                each["value"] = value.clone();
            }
        }
    }

    fn act(&mut self, id: &str, action: &str) {
        if id == "before" && matches!(action, "seen" | "use") {
            self.everywhere.before.clear();
        }
        if let (Some(host), "offer-again") = (id.strip_prefix("never-"), action)
            && let Some(never) = self.browser["never"].as_array_mut()
        {
            never.retain(|each| each != &json!(host));
        }
        if let (Some(permission), Some(opened)) = (id.strip_prefix("allows-"), action.strip_prefix("open-"))
            && permission == opened
        {
            self.computer.opened_panes.push(opened.into());
        }
    }
}

/// A page a test added, each row given its revision.
pub(super) fn stamped(mut page: Value) -> Value {
    for group in page["groups"].as_array_mut().into_iter().flatten() {
        for each in group["rows"].as_array_mut().into_iter().flatten() {
            for item in each.get_mut("items").and_then(Value::as_array_mut).into_iter().flatten() {
                *item = row(item.take());
            }
            for offered in each.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(form) = offered.get_mut("form") { *form = row(form.take()); }
            }
            if let Some(form) = each.get_mut("add").and_then(|add| add.get_mut("form")) { *form = row(form.take()); }
            *each = row(each.take());
        }
    }
    page
}

/// A page's row by id, a list's items too.
fn find(page: &Value, id: &str) -> Option<Value> {
    page["groups"].as_array()?.iter().flat_map(|group| group["rows"].as_array().into_iter().flatten()).flat_map(|row| std::iter::once(row).chain(row["items"].as_array().into_iter().flatten())).find(|row| row["id"] == json!(id)).cloned()
}

/// A change made on old data, as the box refuses it: from another computer's app, saying where
/// the page was updated from (#994).
fn changed_since(name: &str, here: bool) -> String {
    if here { "It changed since you read it.".into() } else { format!("Updated from {name} — check and try again") }
}
