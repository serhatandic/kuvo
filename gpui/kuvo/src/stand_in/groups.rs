//! The stand-in box's group chats, in a box's own shapes (PROTOCOL.md, `kuvo/groups`): the chats
//! that live on it with their bots, one chat's messages, who can be in one
//! (`kuvo/groups/joinable`), and writing, stopping, keeping going, marking read, handing out a
//! wrap-up's parts, making, changing and deleting one. As a box's bridge does, it decides what a
//! chat may be (a name, two bots of those it offers) and words its refusals: the app draws what
//! it says. Times are the box's seconds.
//!
//! Its samples: "Launch crew" mid-discussion (three bots, one talking, and a message from a bot
//! that's gone since), "Design review" paused after its turns with a wrap-up (one bot that left
//! it is still a bot here), and "Weekly planning", made and nothing said yet.

use kuvo_protocol::routes::get_kuvo_groups_id_mentions::Status200 as GroupMentions;
use serde_json::{Value, json};

/// One chat as the stand-in keeps it: its bots by id.
#[derive(Clone, Debug)]
struct Chat {
    id: String,
    name: String,
    /// When it was made (seconds); none, as an older computer lists it.
    created: Option<f64>,
    purpose: Option<String>,
    members: Vec<String>,
    messages: Vec<Value>,
    speaking: Option<String>,
    discussing: bool,
    paused: bool,
    unread: bool,
    activity: Vec<Value>,
    /// The bot talking still has something of its own to finish first.
    busy: bool,
    /// The bots whose working part waits on their own conversation, stopped.
    stopped: Vec<String>,
    /// Waiting on you: an ask of one of its bots in its turn.
    asking: bool,
}

/// The stand-in's group chats.
#[derive(Default)]
pub struct Groups {
    chats: Vec<Chat>,
    next: u64,
    /// The chats can't be reached now (503, as with the coding agents' bridge down).
    pub down: bool,
}

/// Who wrote a message, and when (seconds).
fn message(id: &str, author: Option<&str>, at: f64, text: &str) -> Value {
    let mut message = json!({ "id": id, "text": text, "time": at, "kind": "message" });
    if let Some(author) = author {
        message["author"] = json!(author);
    }
    message
}

fn step(id: &str, name: &str, input: Value) -> Value {
    json!({ "type": "tool", "id": id, "name": name, "state": { "status": "completed", "input": input, "content": [] } })
}

impl Groups {
    /// The sample chats, as they'd be at `now` (ms).
    pub fn sample(now: f64) -> Groups {
        let now = now / 1000.0;
        let (minute, hour, day) = (60.0, 3600.0, 86_400.0);
        let mut release = message(
            "gm_l2",
            Some("bot_release"),
            now - 40.0 * minute,
            "Three things are still open:\n\n1. The sign-up fix (#482), in review\n2. The new pricing page copy\n3. The release notes\n\nThe first two should land Thursday. @Docs Keeper owns the notes.",
        );
        release["steps"] = json!([step("st_l2", "shell", json!({ "command": "gh pr list --label 2.4" }))]);
        let mut mira = message(
            "gm_l5",
            Some("bot_mira"),
            now - 12.0 * minute,
            "The sign-up fix is good to go: I ran its tests against staging and all 10 pass.\n\nOne thing before Friday: a taken email still gets “Something went wrong”. It should say the email already has an account.",
        );
        mira["steps"] = json!([step("st_l5a", "read", json!({ "filePath": "/Users/sam/Projects/website/web/src/signup/Form.tsx" })), step("st_l5b", "shell", json!({ "command": "npm test -- signup" }))]);
        let launch = Chat {
            id: "grp_launch".into(),
            name: "Launch crew".into(),
            created: Some(now - 9.0 * day),
            purpose: Some("Get 2.4 out the door on Friday".into()),
            members: vec!["bot_mira".into(), "bot_release".into(), "bot_docs".into()],
            messages: vec![
                message("gm_l1", None, now - 42.0 * minute, "We ship 2.4 on Friday. @Release Captain, what’s still open? Everyone else, say if anything worries you."),
                release,
                // A bot that's gone since (deleted): the chat keeps what it said.
                message("gm_l3", Some("bot_quill"), now - 30.0 * minute, "I’d hold the pricing page until legal has read the new copy."),
                json!({ "id": "gm_l4", "text": "Quill left the chat.", "time": now - 20.0 * minute, "kind": "note" }),
                mira,
            ],
            speaking: Some("bot_docs".into()),
            discussing: true,
            paused: false,
            unread: true,
            activity: vec![json!({ "kind": "tool", "call": { "type": "tool", "id": "st_l6", "name": "read", "line": "Reading CHANGELOG.md", "state": { "status": "running", "input": { "filePath": "/Users/sam/Projects/website/CHANGELOG.md" } } },
                "said": { "phase": "running", "mark": "look", "title": "Reading CHANGELOG.md", "order": 3, "line": { "step": "st_l6", "verb": "Reading", "object": "CHANGELOG.md", "running": true, "look": "work", "nods": 2 } } })],
            busy: false,
            stopped: Vec::new(),
            asking: false,
        };
        let mut wrap = message(
            "gm_d4",
            Some("bot_mira"),
            now - 2.0 * day + 20.0 * minute,
            "We agree on the cards; the FAQ needs answers first. Here’s who does what:",
        );
        wrap["kind"] = json!("wrapUp");
        wrap["tasks"] = json!([
            { "id": "tk_1", "bot": "bot_mira", "task": "Tighten the spacing on the pricing cards", "state": "done", "title": "Done", "started": now - 2.0 * day + 30.0 * minute, "finished": now - 2.0 * day + hour },
            { "id": "tk_2", "bot": "bot_inbox", "task": "Draft answers for the five questions support gets most", "state": "working", "title": "Waiting: Inbox Helper’s conversation is stopped", "started": now - 2.0 * day + 30.0 * minute, "after": [] },
        ]);
        let design = Chat {
            id: "grp_design".into(),
            name: "Design review".into(),
            created: Some(now - 3.0 * day),
            purpose: None,
            members: vec!["bot_mira".into(), "bot_inbox".into()],
            messages: vec![
                json!({ "id": "gm_d1", "text": "The pricing page, before it ships", "time": now - 2.0 * day, "kind": "meeting" }),
                message("gm_d2", Some("bot_mira"), now - 2.0 * day + 2.0 * minute, "The three cards read well now. The gap between the price and the button is too big on narrow screens."),
                // A bot still here that has left this chat since.
                message("gm_d3", Some("bot_docs"), now - 2.0 * day + 5.0 * minute, "The FAQ under the cards links to two pages that don’t exist yet."),
                wrap,
            ],
            speaking: None,
            discussing: false,
            paused: true,
            unread: false,
            activity: Vec::new(),
            // Inbox Helper's conversation was stopped while it did its part.
            busy: false,
            stopped: vec!["bot_inbox".into()],
            asking: false,
        };
        let planning = Chat {
            id: "grp_planning".into(),
            name: "Weekly planning".into(),
            created: Some(now - 30.0 * day),
            purpose: Some("Plan the week on Monday mornings".into()),
            members: vec!["bot_release".into(), "bot_docs".into()],
            messages: Vec::new(),
            speaking: None,
            discussing: false,
            paused: false,
            unread: false,
            activity: Vec::new(),
            busy: false,
            stopped: Vec::new(),
            asking: false,
        };
        Groups { chats: vec![launch, design, planning], next: 1, down: false }
    }

    /// No group chats.
    pub fn none() -> Groups {
        Groups { chats: Vec::new(), next: 1, down: false }
    }

    /// One chat, `name`, with `members` (bot ids) and what was said in it (times in seconds),
    /// finished: no one talking, nothing unread.
    pub fn only(id: &str, name: &str, purpose: Option<&str>, members: &[&str], messages: Vec<Value>) -> Groups {
        let chat = Chat {
            id: id.into(), name: name.into(), created: None, purpose: purpose.map(Into::into), members: members.iter().map(|member| (*member).to_owned()).collect(), messages,
            speaking: None, discussing: false, paused: false, unread: false, activity: Vec::new(), busy: false, stopped: Vec::new(), asking: false,
        };
        Groups { chats: vec![chat], next: 1, down: false }
    }

    /// Its answer to `method route`, if it's one of the group chats' routes, and the chat it changed.
    /// `bots`: the box's bots, then your other computers' (`computer`), as `kuvo/bots` lists them;
    /// `now` in ms.
    pub fn answer(&mut self, method: &str, route: &str, body: &Value, bots: &[Value], now: f64) -> Option<(u16, Value, Option<String>)> {
        let now = now / 1000.0;
        let segments: Vec<&str> = route.split('/').collect();
        if !matches!(segments.as_slice(), ["kuvo", "groups", ..]) {
            return None;
        }
        if self.down {
            return Some((503, json!({ "message": "This Mac’s coding agents aren’t running." }), None));
        }
        let joinable = || -> Vec<Value> { bots.iter().map(member).collect() };
        Some(match (method, segments.as_slice()) {
            ("GET", ["kuvo", "groups"]) => (200, self.list(bots), None),
            ("GET", ["kuvo", "groups", "joinable"]) => (200, json!({ "bots": joinable() }), None),
            ("POST", ["kuvo", "groups"]) => {
                let members = match self.check(body, bots, true) {
                    Ok(checked) => checked.unwrap_or_default(),
                    Err(refused) => return Some((refused.0, refused.1, None)),
                };
                let id = format!("grp_new{}", self.next);
                self.next += 1;
                let purpose = body["purpose"].as_str().map(str::trim).filter(|purpose| !purpose.is_empty()).map(str::to_owned);
                let chat = Chat { id: id.clone(), name: body["name"].as_str().unwrap_or("").trim().to_owned(), created: Some(now), purpose, members, messages: Vec::new(), speaking: None, discussing: false, paused: false, unread: false, activity: Vec::new(), busy: false, stopped: Vec::new(), asking: false };
                let said = listed(&chat, bots);
                self.chats.push(chat);
                (201, json!({ "group": said }), Some(id))
            }
            (_, ["kuvo", "groups", id, rest @ ..]) => {
                let Some(at) = self.chats.iter().position(|chat| chat.id == *id) else { return Some((404, json!({ "message": "There’s no such group chat here." }), None)) };
                let id = (*id).to_owned();
                match (method, rest) {
                    ("GET", []) => (200, said(&self.chats[at]), None),
                    ("POST", []) => {
                        let given = body["text"].as_str().unwrap_or("");
                        let text = given.trim().to_owned();
                        if text.is_empty() {
                            return Some((400, json!({ "message": "Write something to send." }), None));
                        }
                        let chat = &mut self.chats[at];
                        let message_id = format!("gm_new{}", self.next);
                        self.next += 1;
                        let mut said = message(&message_id, None, now, &text);
                        // What was pasted in it, kept as the box keeps it: of the words trimmed.
                        let lead = given.len() - given.trim_start().len();
                        let marks: Vec<kuvo_box::parts::Pasted> = serde_json::from_value(body["pasted"].clone()).unwrap_or_default();
                        let pasted = kuvo_box::parts::pasted_in(&text, marks.into_iter().map(|each| kuvo_box::parts::Pasted { start: each.start.saturating_sub(lead), end: each.end.saturating_sub(lead).min(text.len()) }));
                        if !pasted.is_empty() {
                            said["pasted"] = json!(pasted);
                        }
                        chat.messages.push(said);
                        // Who talks next is the bridge's to say: here, the first it names, else the first.
                        let named = chat.members.iter().find(|member| bots.iter().any(|bot| bot["id"] == json!(member) && bot["name"].as_str().is_some_and(|name| text.contains(&format!("@{name}"))))).cloned();
                        chat.speaking = named.or_else(|| chat.members.first().cloned());
                        chat.discussing = true;
                        chat.paused = false;
                        chat.activity = vec![json!({ "kind": "thinking", "text": "Reading what you wrote" })];
                        (200, json!({}), Some(id))
                    }
                    ("POST", ["stop"]) => {
                        let chat = &mut self.chats[at];
                        chat.discussing = false;
                        chat.speaking = None;
                        chat.activity.clear();
                        (200, json!({}), Some(id))
                    }
                    ("POST", ["keep-going"]) => {
                        let chat = &mut self.chats[at];
                        chat.paused = false;
                        chat.discussing = true;
                        chat.speaking = chat.members.first().cloned();
                        (200, json!({}), Some(id))
                    }
                    ("POST", ["viewed"]) => {
                        self.chats[at].unread = false;
                        (200, json!({}), Some(id))
                    }
                    ("POST", ["start"]) => {
                        let wanted = body["message"].as_str().unwrap_or("");
                        let chat = &mut self.chats[at];
                        let Some(wrap) = chat.messages.iter_mut().find(|message| message["id"] == json!(wanted)) else { return Some((404, json!({ "message": "That wrap-up isn’t in the chat." }), None)) };
                        for task in wrap["tasks"].as_array_mut().into_iter().flatten() {
                            if task["state"] == json!("proposed") {
                                task["state"] = json!("waiting");
                                task["title"] = json!("Waiting");
                            }
                        }
                        (200, json!({}), Some(id))
                    }
                    ("PATCH", []) => {
                        let members = match self.check(body, bots, false) {
                            Ok(members) => members,
                            Err(refused) => return Some((refused.0, refused.1, None)),
                        };
                        let chat = &mut self.chats[at];
                        if let Some(name) = body["name"].as_str() {
                            chat.name = name.trim().to_owned();
                        }
                        if let Some(purpose) = body["purpose"].as_str() {
                            chat.purpose = Some(purpose.trim().to_owned()).filter(|purpose| !purpose.is_empty());
                        }
                        if let Some(members) = members {
                            chat.members = members;
                        }
                        (200, json!({ "group": listed(chat, bots) }), Some(id))
                    }
                    ("DELETE", []) => {
                        self.chats.remove(at);
                        (200, json!({}), Some(id))
                    }
                    _ => (404, json!({ "message": "There’s no such route." }), None),
                }
            }
            _ => return None,
        })
    }

    /// What New Group or a change gives, as the bridge checks it: a name, and at least two of the
    /// bots it offers. `whole`: New Group (a name and bots are needed); else only what's given.
    fn check(&self, body: &Value, bots: &[Value], whole: bool) -> Result<Option<Vec<String>>, (u16, Value)> {
        let name = body["name"].as_str().map(str::trim);
        if (whole && name.is_none()) || name == Some("") {
            return Err((400, json!({ "message": "A group chat needs a name." })));
        }
        let Some(members) = body["members"].as_array() else {
            return if whole { Err((400, json!({ "message": "A group chat needs at least two bots." }))) } else { Ok(None) };
        };
        let members: Vec<String> = members.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        if members.len() < 2 {
            return Err((400, json!({ "message": "A group chat needs at least two bots." })));
        }
        if let Some(stranger) = members.iter().find(|id| !bots.iter().any(|bot| bot["id"] == json!(id))) {
            return Err((404, json!({ "message": format!("There’s no bot {stranger} that can be in it.") })));
        }
        Ok(Some(members))
    }

    /// `bot`'s conversation resumed (`kuvo/sessions/<its session>/queue/resume`): its parts go on.
    /// The chats it changed.
    pub fn resumed(&mut self, bot: &str) -> Vec<String> {
        let mut changed = Vec::new();
        for chat in &mut self.chats {
            if chat.stopped.iter().any(|each| each == bot) {
                chat.stopped.retain(|each| each != bot);
                changed.push(chat.id.clone());
            }
        }
        changed
    }

    pub(super) fn mentions(&self, id: &str, typed: &str, bots: &[Value]) -> Option<GroupMentions> {
        let chat = self.chats.iter().find(|chat| chat.id == id)?;
        let mentions = super::mentions::suggestions(bots, &chat.members, None, typed);
        Some(GroupMentions { mentions })
    }

    /// The chats as `kuvo/groups` lists them (for its followers).
    pub fn list(&self, bots: &[Value]) -> Value {
        json!({ "groups": self.chats.iter().map(|chat| listed(chat, bots)).collect::<Vec<_>>() })
    }

    /// The chat's line for those following it (`kuvo/groups/<id>/events`), as it is now.
    pub fn line(&self, id: &str) -> Option<String> {
        self.chats.iter().find(|chat| chat.id == id).map(|chat| said(chat).to_string())
    }

    /// `group`'s bots are `members`, in that order.
    pub fn set_members(&mut self, group: &str, members: &[&str]) {
        if let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == group) {
            chat.members = members.iter().map(|id| (*id).to_owned()).collect();
        }
    }

    /// Its bots are done talking.
    pub fn rests(&mut self, group: &str) {
        let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == group) else { return };
        chat.speaking = None;
        chat.discussing = false;
        chat.activity.clear();
    }

    /// `bot` has the floor in `group`, its message waiting behind something of its own, or on its
    /// conversation you stopped (`stopped`).
    pub fn busy(&mut self, group: &str, bot: &str, stopped: bool) {
        let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == group) else { return };
        chat.speaking = Some(bot.to_owned());
        chat.discussing = true;
        chat.activity.clear();
        chat.busy = true;
        chat.stopped.retain(|id| id != bot);
        if stopped {
            chat.stopped.push(bot.to_owned());
        }
    }

    /// A quiet line of the box's own in `group` now (ms): what an ask of one of its bots was answered with.
    pub fn note(&mut self, group: &str, text: &str, now: f64) {
        let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == group) else { return };
        let id = format!("gm_note{}", self.next);
        self.next += 1;
        chat.messages.push(json!({ "id": id, "text": text, "time": now / 1000.0, "kind": "note" }));
    }

    /// Whether `group` waits on you (an ask of one of its bots in its turn), as its box lists it.
    pub fn asking(&mut self, group: &str, asking: bool) {
        if let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == group) {
            chat.asking = asking;
        }
    }

    /// The last words in Launch crew's chat come with who does what.
    pub(super) fn split(&mut self, asked: bool) {
        let Some(message) = self.chats.iter_mut().find(|chat| chat.id == "grp_launch").and_then(|chat| chat.messages.last_mut()) else { return };
        let parts = [("tk_l1", "bot_release", "Release Captain", "Builds the release and checks it", ""),
            ("tk_l2", "bot_mira", "Mira", "Writes the post and the email", ""),
            ("tk_l3", "bot_docs", "Docs Keeper", "Updates the setup guide", "Release Captain")];
        message["kind"] = json!("wrapUp");
        message["tasks"] = parts.iter().map(|(id, bot, _, task, after)| {
            let after: &[&str] = if after.is_empty() { &[] } else { &["bot_release"] };
            json!({ "id": id, "bot": bot, "task": task, "state": "proposed", "title": "Not started", "after": after })
        }).collect();
        if asked {
            let changes: Vec<Value> = parts.iter().map(|(id, bot, name, task, after)| {
                let mut part = json!({ "key": id, "title": name, "style": "line", "now": task, "editable": false, "bot": bot });
                if !after.is_empty() { part["small"] = json!(format!("After {after}")); }
                part
            }).collect();
            let (title, line, id) = ("Start with this split?", "Release Captain leads Launch crew", message["id"].clone());
            message["ask"] = json!({ "id": format!("split:{}", id.as_str().unwrap_or_default()), "kind": "other", "session": "grp_launch", "title": title, "message": line, "dismiss": false,
                "proposal": { "kind": "split", "version": id, "line": line, "accept": "Start", "destructive": false, "changes": changes },
                "shown": { "title": title, "line": line, "about": "split", "waits": true, "at": 1.0, "from": { "name": "Release Captain", "bot": "bot_release" },
                    "note": "To change it, say so below.", "yes": "Start" } });
        }
    }

    /// What the bot speaking in `group` does now, as its own conversation's `line` says it.
    pub fn does(&mut self, group: &str, line: &Value) {
        let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == group) else { return };
        chat.activity = vec![json!({ "kind": "thinking", "text": "What changed since the last release?", "said": { "phase": "did", "mark": "think", "title": "", "order": 4, "line": line } })];
    }

    /// Makes `bot` say `text` in `group` now (ms), and ends its turn.
    pub fn say(&mut self, group: &str, bot: &str, text: &str, now: f64) {
        let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == group) else { return };
        let id = format!("gm_said{}", self.next);
        self.next += 1;
        chat.messages.push(message(&id, Some(bot), now / 1000.0, text));
        chat.speaking = None;
        chat.discussing = false;
        chat.activity.clear();
        chat.busy = false;
        chat.unread = true;
    }
}

/// A bot as a chat lists it: one of another computer's with that computer's name, its folder
/// empty (it's there).
fn member(bot: &Value) -> Value {
    let mut member = json!({ "id": bot["id"], "name": bot["name"], "look": bot["look"], "session": bot["session"], "directory": bot["folder"].as_str().unwrap_or(""), "agents": bot["agents"] == json!(true) });
    if let Some(computer) = bot["computer"].as_str() {
        member["computer"] = json!(computer);
        member["directory"] = json!("");
        if let Some(key) = bot["box"].as_str().filter(|key| !key.is_empty()) {
            member["box"] = json!(key);
        }
    }
    member
}

/// A chat as `kuvo/groups` lists it: what it doesn't have is left out, never null.
fn listed(chat: &Chat, bots: &[Value]) -> Value {
    let members: Vec<Value> = chat.members.iter().filter_map(|id| bots.iter().find(|bot| bot["id"] == json!(id))).map(member).collect();
    let mut listed = json!({ "id": chat.id, "name": chat.name, "members": members, "discussing": chat.discussing, "paused": chat.paused, "unread": chat.unread });
    if let Some(created) = chat.created {
        listed["created"] = json!(created);
    }
    if chat.asking {
        listed["asking"] = json!(true);
    }
    if let Some(purpose) = &chat.purpose {
        listed["purpose"] = json!(purpose);
    }
    if let Some(speaking) = &chat.speaking {
        listed["speaking"] = json!(speaking);
    }
    if let Some(last) = chat.messages.last() {
        let mut last = last.clone();
        last.as_object_mut().map(|last| last.remove("steps"));
        // (Its words in one plain line, after who said them, as its box puts it.)
        let said: String = last["text"].as_str().unwrap_or("").replace(['*', '`', '#'], "").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(96).collect();
        let name = match last["author"].as_str() {
            Some(author) => bots.iter().find(|bot| bot["id"] == json!(author)).and_then(|bot| bot["name"].as_str()),
            None => (last["kind"] == json!("message")).then_some("You"),
        };
        last["line"] = json!(name.map_or(said.clone(), |name| format!("{name}: {said}")));
        last.as_object_mut().map(|last| last.remove("ask"));
        listed["last"] = last;
    }
    listed
}

/// One chat as `kuvo/groups/<id>` says it.
fn said(chat: &Chat) -> Value {
    let mut asks = Vec::new();
    let mut said = json!({ "messages": chat.messages, "discussing": chat.discussing, "paused": chat.paused });
    // (What `split` kept beside the work: said while it waits for the yes.)
    for message in said["messages"].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut).collect::<Vec<_>>() {
        let Some(ask) = message.remove("ask") else { continue };
        if message["tasks"].as_array().is_some_and(|tasks| tasks.iter().any(|task| task["state"] == json!("proposed"))) {
            asks.push(ask);
        }
    }
    if !asks.is_empty() {
        said["asks"] = json!(asks);
    }
    if !chat.stopped.is_empty() {
        said["stopped"] = json!(chat.stopped);
    }
    if let Some(speaking) = &chat.speaking {
        said["speaking"] = json!(speaking);
        if chat.busy {
            said["busy"] = json!(true);
        }
        if !chat.activity.is_empty() {
            said["activity"] = json!(chat.activity);
        }
    }
    said
}
