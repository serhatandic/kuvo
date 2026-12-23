//! What agents propose, as the box says it (`kuvo_services::proposals`): the open card among a
//! conversation's asks, the answer to it, and the record its conversation keeps. The sample is a
//! skill for a team's releases, in a chat of its own.

use super::{Followed, StandIn, State, user};
use serde_json::{Value, json};

pub const RELEASE: &str = "Go through these before you say a release is ready. Stop at the first one that fails and say which.\n\n## Before the build\n\n1. Read `CHANGELOG.md` from the last tag on. Every line should say what someone would notice.\n2. Run `npm test` and `npm run build`. Both have to pass on a clean checkout.\n3. Check that the version in `package.json` is the new one.\n\n## After the build\n\n1. Open the preview and sign up with a new email.\n2. Compare the bundle's size with the last release. Say so if it grew by more than 5%.\n3. Write the release notes in three lines, in plain words.";
const USED: &str = "Someone asks for a release, or says one is ready to go out.";

/// How the sample proposal stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proposal {
    New,
    Change,
    /// A change to a skill someone else makes.
    Theirs,
    /// A change to a skill that has changed since.
    Since,
    /// The person's own skill, to fix by hand.
    ByHand,
    /// Something that isn't a skill: a setting.
    Setting,
    /// One that deletes, with nothing to set.
    SettingDelete,
    /// One that can't be done any more.
    SettingGone,
}

fn field(key: &str, title: &str, style: &str, now: &str) -> Value {
    json!({ "key": key, "title": title, "style": style, "now": now, "editable": true })
}

fn changed(key: &str, title: &str, was: &str, now: &str, patch: &str) -> Value {
    let count = |sign: char| patch.lines().filter(|line| line.starts_with(sign)).count();
    json!({ "key": key, "title": title, "style": "diff", "editable": true, "was": was, "now": now, "patch": patch, "additions": count('+'), "deletions": count('-') })
}

fn same(mut field: Value) -> Value {
    field["same"] = json!(true);
    field
}

/// The card for `which`, as one of `session`'s asks.
pub fn ask(which: Proposal, session: &str) -> Value {
    let base = |title: &str, line: &str, accept: &str, changes: Vec<Value>| json!({
        "id": "prp_release", "session": session, "kind": "other", "posted": true, "dismiss": true, "title": title,
        "message": format!("{line}\n\nTo answer this, open the conversation in an up-to-date Kuvo."),
        "proposal": { "kind": "skill", "version": "1.a", "line": line, "accept": accept, "reject": "Not Now", "destructive": false, "changes": changes }
    });
    let smaller = RELEASE.replace("more than 5%", "more than 2%").replace("in three lines, in plain words.", "in three lines, in plain words.\n4. Ask before you tag. Never push a tag yourself.");
    let patch = "@@ -12,3 +12,4 @@\n 1. Open the preview and sign up with a new email.\n-2. Compare the bundle's size with the last release. Say so if it grew by more than 5%.\n+2. Compare the bundle's size with the last release. Say so if it grew by more than 2%.\n 3. Write the release notes in three lines, in plain words.\n+4. Ask before you tag. Never push a tag yourself.\n";
    let texts = || vec![field("name", "Name", "title", "Release checklist"), field("description", "Used when", "text", USED), field("instructions", "Instructions", "markdown", RELEASE)];
    match which {
        Proposal::New => {
            let mut card = base("Release checklist", "New skill", "Add Skill", texts());
            card["proposal"]["edit"] = json!("Edit Text");
            card["shown"] = json!({ "note": "Every agent on your computers can use it." });
            card
        }
        Proposal::Change | Proposal::Since => {
            let mut card = base("Release checklist", "What changes", "Save", vec![
                same(field("name", "Name", "title", "Release checklist")), same(field("description", "Used when", "text", USED)),
                changed("instructions", "Instructions", RELEASE, &smaller, patch),
            ]);
            card["proposal"]["edit"] = json!("Edit Text");
            if which == Proposal::Since {
                card["proposal"]["version"] = json!("1.b");
                card["proposal"]["note"] = json!("The skill has changed since. This is what would change now.");
            }
            card
        }
        Proposal::Theirs => {
            let was = "Use this whenever you build a screen, a page or a component.\n\n- Pick one typeface with character, and one plain one.\n- One accent color, used only for what can be pressed.\n- Motion only where something changes.";
            let now = was.replace("- One accent color, used only for what can be pressed.", "- Use the colors in `theme.css`. Never add one.");
            let mut card = base("Frontend design", "What changes", "Save", vec![
                same(field("name", "Name", "title", "Frontend design")), same(field("description", "Used when", "text", "Building or reshaping a user interface.")),
                changed("instructions", "Instructions", was, &now, "@@ -3,3 +3,3 @@\n - Pick one typeface with character, and one plain one.\n-- One accent color, used only for what can be pressed.\n+- Use the colors in `theme.css`. Never add one.\n - Motion only where something changes.\n"),
            ]);
            card["proposal"]["edit"] = json!("Edit Text");
            card["proposal"]["warning"] = json!("Saves as your own copy. Updates by anthropics stop.");
            card
        }
        Proposal::ByHand => {
            let mut card = base("Release checklist", "Your skill", "Save", texts());
            card["proposal"]["byHand"] = json!("Changed by you");
            card["proposal"].as_object_mut().expect("a proposal").remove("reject");
            card
        }
        Proposal::Setting => {
            let mut card = base("Permissions", "Setting on Studio", "Change", vec![
                json!({ "key": "value", "title": "New sessions start in", "style": "line", "was": "Ask First", "now": "Accept Edits", "editable": false }),
            ]);
            card["proposal"]["kind"] = json!("setting");
            card["proposal"]["reason"] = json!("You asked to stop being asked about every edit.");
            card
        }
        Proposal::SettingDelete | Proposal::SettingGone => {
            let mut card = base("Storage › 14 archived sessions › Delete", "Delete 14 archived sessions? · Studio", "Delete Sessions", vec![]);
            card["proposal"]["kind"] = json!("setting");
            if matches!(which, Proposal::SettingGone) {
                card["proposal"].as_object_mut().expect("a proposal").remove("accept");
                card["proposal"]["line"] = json!("Setting on Studio");
                card["proposal"]["note"] = json!("There are no archived sessions left to delete.");
                card["shown"] = json!({ "title": "Delete 14 archived sessions?", "line": "On Studio" });
            } else {
                card["proposal"]["destructive"] = json!(true);
                card["shown"] = json!({ "title": "Delete 14 archived sessions?", "line": "On Studio" });
                card["proposal"]["warning"] = json!("Their conversations are deleted from Studio. This can’t be undone.");
            }
            card
        }
    }
}

/// `ask`'s proposal as its conversation keeps it once it's answered.
pub fn record(ask: &Value, added: bool, edited: &Value) -> Value {
    let proposal = &ask["proposal"];
    let new = proposal["line"] == "New skill";
    let mut title = ask["title"].clone();
    let changes: Vec<Value> = proposal["changes"].as_array().into_iter().flatten().filter(|change| change["same"] != true).map(|change| {
        let mut change = change.clone();
        if let Some(text) = change["key"].as_str().and_then(|key| edited.get(key)).cloned() {
            if change["style"] == "title" { title = text.clone(); }
            change["now"] = text;
        }
        change
    }).collect();
    let mut kept = json!({ "id": ask["id"], "kind": proposal["kind"], "title": title, "line": proposal["line"], "changes": changes });
    if added {
        kept["words"] = json!(format!("{}. Every agent uses it from its next message.", if new { "Added" } else { "Saved" }));
        kept["open"] = json!("skill:release-checklist");
    } else {
        kept["words"] = json!(if new { "Not added" } else { "Not saved" });
        kept["again"] = json!("Show Again");
    }
    kept
}

impl State {
    /// The answer to a proposal's card, as its box takes it; none: `ask` isn't one.
    pub(super) fn proposal_answered(&mut self, session: &str, ask: &str, body: &Value) -> Option<(u16, Value)> {
        let open = self.asks.get(session).and_then(|asks| asks.iter().position(|each| each["id"] == ask && each["proposal"].is_object()));
        if body["answer"] == "again" {
            let card = self.proposals_kept.remove(ask)?;
            self.asks.entry(session.to_owned()).or_default().push(card);
            self.told(session, Followed::Asks);
            return Some((200, json!({})));
        }
        let at = open?;
        if let Some((status, words, field)) = self.proposal_refused.take() {
            let mut why = json!({ "message": words });
            if let Some(field) = field { why["field"] = json!(field); }
            return Some((status, why));
        }
        let card = self.asks.get_mut(session).expect("its asks").remove(at);
        let kept = record(&card, body["answer"] == "once", &body["edited"]);
        self.proposals_kept.insert(ask.to_owned(), card);
        let id = self.id("msg");
        let mut message = user(&id, super::now_ms(), "[The user answered]");
        message["metadata"]["kuvo"] = json!({ "note": { "from": "Your answer", "line": kept["words"] }, "answer": { "ask": ask, "asked": 0 }, "proposal": kept });
        self.messages.entry(session.to_owned()).or_default().push(message);
        self.told(session, Followed::Asks);
        Some((200, json!({})))
    }
}

impl StandIn {
    /// The open proposal of `session` ends by itself, as its box ends one left for three days, and the
    /// chat goes on.
    pub fn offer_left(&self, session: &str, now: f64) {
        let mut state = self.state();
        let card = state.asks.get_mut(session).expect("its asks").remove(0);
        let mut kept = record(&card, false, &Value::Null);
        kept["words"] = json!("Not added: no answer in 3 days");
        state.proposals_kept.insert(card["id"].as_str().expect("its id").to_owned(), card);
        state.messages.entry(session.to_owned()).or_default().push(json!({ "type": "synthetic", "id": "msg_skill_left", "time": { "created": now - 20_000. },
            "text": "Release checklist: not added, no answer in 3 days.", "metadata": { "kuvo": { "notice": true, "proposal": kept } } }));
        state.told(session, Followed::Asks);
    }

    /// `session` as a chat in which its agent proposed `which`, and it waits.
    pub fn proposing(&self, session: &str, which: Proposal, now: f64) {
        let (asked, said) = match which {
            Proposal::New => ("Every release I tell you the same five things. Make a skill of it, so I don't have to.", "I went through our last three releases and wrote down what you asked for each time. The first list is for before the build, the second for after it."),
            Proposal::Change | Proposal::Since => ("Last time you pushed the tag yourself. And 5% is too much, make it 2.", "Both are in the skill now, once you save it."),
            Proposal::Theirs => ("The design skill keeps inventing colors. Ours are in theme.css.", "It tells agents to pick an accent color. I'd have it use yours instead."),
            Proposal::ByHand => ("I want to fix a line in the release skill myself.", "Here it is."),
            Proposal::Setting => ("Stop asking me about every edit in new sessions.", "That's one setting."),
            Proposal::SettingDelete | Proposal::SettingGone => ("The disk is almost full. What can go?", "Your archived sessions take 4.2 GB."),
        };
        let mut state = self.state();
        state.messages.insert(session.to_owned(), vec![
            user("msg_skill_u", now - 90_000., asked),
            json!({ "type": "assistant", "id": "msg_skill_a", "time": { "created": now - 88_000., "completed": now - 30_000. }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": said }] }),
            json!({ "type": "idle", "id": "msg_skill_i", "time": { "created": now - 30_000. }, "outcome": "succeeded" }),
        ]);
        state.asks.insert(session.to_owned(), vec![super::shown::complete(session, 0, ask(which, session))]);
        state.told(session, Followed::Asks);
    }

    /// The next answer to a proposal is turned down in these words, said of one of its texts
    /// where there's a `field`.
    pub fn refuse_proposal(&self, status: u16, words: &str, field: Option<&str>) {
        self.state().proposal_refused = Some((status, words.to_owned(), field.map(str::to_owned)));
    }
}
