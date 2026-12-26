//! One field for skills and services (`marketplace.look`): what a pasted text leads to, adding what
//! was chosen from it, and the page's two halves as they're drawn (`page`).

use serde::Deserialize;
use serde_json::{Value, json};

use super::{AppDetails, IntegrationAdded, Market, MarketAction, MarketComputer, MarketItem};
use crate::BoxClient;
use crate::Result;
use crate::transport::Request;

const ROOT: &str = "kuvo/marketplace";

/// The box looks at any pasted text and says what it is, and says what's in Yours and Browse.
pub const LOOK: &str = "marketplace.look";

/// The page as it's drawn: what this setup has, and what it hasn't.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Page {
    /// Under the page's title.
    #[serde(default)]
    pub line: String,
    /// In its place while the main computer hasn't confirmed the list.
    #[serde(default)]
    pub late: Option<String>,
    /// The same where Kuvo's own list couldn't be checked: what's offered is the last good one.
    #[serde(default, rename = "catalogLate")]
    pub catalog_late: Option<String>,
    #[serde(default)]
    pub yours: Vec<Section>,
    #[serde(default)]
    pub browse: Vec<Section>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Section {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub line: String,
    #[serde(default)]
    pub rows: Vec<Row>,
}

/// A row, whole: its details are its item's, by id, in the answer's areas.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Row {
    pub id: String,
    /// `integration`, `skill`, `collection`, or `wait`: a link GitHub makes Kuvo wait for.
    #[serde(default)]
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub by: Option<String>,
    /// Where it is, when that isn't on every computer alike: goes before whose it is.
    #[serde(default)]
    pub place: Option<String>,
    #[serde(default)]
    pub line: String,
    /// Someone has to act: its line says what.
    #[serde(default)]
    pub needs: bool,
    /// A route answering a picture: a service's logo, or a maker's.
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub action: Option<MarketAction>,
    #[serde(default)]
    pub on: Option<bool>,
    #[serde(default, rename = "onWhy")]
    pub on_why: Option<String>,
    /// Pressed, this text is looked at, as if it had been pasted.
    #[serde(default)]
    pub look: Option<String>,
    /// When a `wait` is looked at again: goes where its line says `{time}`.
    #[serde(default)]
    pub until: Option<f64>,
    /// What typed words are looked for in, in small letters.
    #[serde(default)]
    pub find: String,
}

impl Page {
    /// What's said under the title in place of its line, while something here may be behind.
    pub fn behind(&self) -> Option<String> {
        self.late.clone().or_else(|| self.catalog_late.clone())
    }

    /// COMPAT(2027-03-22): the page of a computer whose Kuvo lists by area and says no `page`:
    /// the same rows from its areas, as far as they say.
    pub fn from_areas(market: &Market) -> Self {
        let items = |area: &str| market.area(area).map(|area| area.items.as_slice()).unwrap_or_default();
        let rows = |items: &[MarketItem], had: bool, row: fn(&MarketItem) -> Row| {
            let mut rows: Vec<Row> = items.iter().filter(|item| (item.installed || item.added || item.is_local()) == had).map(row).collect();
            rows.sort_by_key(|row| (!row.needs && row.action.as_ref().is_none_or(|action| action.id != "update"), row.title.to_lowercase()));
            rows
        };
        let section = |id: &str, title: &str, line: &str, rows: Vec<Row>| Section { id: id.into(), title: title.into(), line: line.into(), rows };
        let (apps, skills) = (items("apps"), items("skills"));
        Self {
            line: "For every agent, on all your computers.".into(),
            catalog_late: None,
            late: market.unanswered().then(|| market.area("apps").map(|area| area.line.clone())).flatten(),
            yours: vec![
                section("integrations", "Integrations", "What your agents can reach", rows(apps, true, Row::integration)),
                section("skills", "Skills", "What your agents know how to do", rows(skills, true, Row::skill)),
            ],
            browse: vec![
                section("integrations", "Integrations", "What your agents can reach", rows(apps, false, Row::integration)),
                section("kuvo-skills", "Skills by Kuvo", "Short and general, for every agent", rows(skills, false, Row::skill)),
            ],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.yours.iter().all(|section| section.rows.is_empty())
    }

    pub fn row(&self, id: &str) -> Option<&Row> {
        self.yours.iter().chain(&self.browse).flat_map(|section| &section.rows).find(|row| row.id == id)
    }

    /// One row as it is now, in its place.
    pub fn put(&mut self, row: Row) {
        if let Some(had) = self.yours.iter_mut().flat_map(|section| &mut section.rows).find(|had| had.id == row.id) {
            *had = row;
        }
    }
}

impl Row {
    fn of(item: &MarketItem, kind: &str, icon: &str) -> Self {
        Self {
            id: item.id.clone(),
            kind: kind.into(),
            title: item.title.clone(),
            line: item.summary.clone(),
            icon: Some(icon.into()),
            find: format!("{}\n{}\n{}", item.title, item.id, item.summary).to_lowercase(),
            ..Self::default()
        }
    }

    fn integration(item: &MarketItem) -> Self {
        let mut row = Self::of(item, "integration", if item.is_local() { "terminal" } else { "globe" });
        row.picture.clone_from(&item.logo);
        if let Some(address) = item.address.as_ref().filter(|address| !address.is_empty()) {
            row.line.clone_from(address);
        } else if let Some(computer) = item.computer_name.as_ref().filter(|_| item.is_local()) {
            row.line = format!("A command on {computer}");
        }
        if !(item.installed || item.added || item.is_local()) {
            row.action = item.actions.iter().find(|action| action.id == "add" && action.enabled).cloned();
            return row;
        }
        let missing = item.signed_in.as_ref().is_some_and(|signed| signed.action.is_some());
        let asks = item.signed_in.is_none() && item.connection.as_deref() == Some("sign-in");
        if missing || asks {
            row.needs = true;
            row.line = item.signed_in.as_ref().filter(|signed| signed.count > 0).map_or_else(|| "Needs you to sign in".into(), |signed| signed.words.clone());
            row.action = Some(MarketAction { id: "sign-in".into(), title: "Sign In".into(), enabled: true, ..MarketAction::default() });
        } else {
            row.state = item.status.as_ref().map(|status| status.words.clone()).or_else(|| item.signed_in.as_ref().map(|_| "Connected".into()));
        }
        row
    }

    fn skill(item: &MarketItem) -> Self {
        let mut row = Self::of(item, "skill", match item.origin.as_deref() {
            Some("local" | "created") => "pencil",
            Some("catalog") => "sparkle",
            _ => "folder",
        });
        let wanted = if item.installed { "update" } else { "add" };
        row.action = item.actions.iter().find(|action| action.id == wanted && action.enabled).cloned().map(|mut action| {
            if action.id == "add" { action.title = "Add".into(); }
            action
        });
        if item.installed {
            row.by = item.detail.clone();
            row.on = item.enabled;
            row.on_why.clone_from(&item.switch_why);
        }
        row
    }
}

/// What a pasted text is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Not known from the text alone: asked again, the box goes and looks.
    Looking,
    /// Words to search what's here for.
    Search,
    Skill,
    Skills,
    Service,
    Command,
    Nothing,
    /// GitHub takes no more requests until `until`; the box looks again by itself.
    Wait,
    /// It couldn't look.
    Failed,
    #[default]
    #[serde(other)]
    Unknown,
}

/// One step on the way to what was found.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Step {
    pub line: String,
    #[serde(default)]
    pub code: String,
}

/// More skills beside the one shown, and the text that shows them.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Others {
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Look {
    pub kind: Kind,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub line: String,
    #[serde(default)]
    pub trail: Vec<Step>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub skill: Option<Offer>,
    #[serde(default)]
    pub skills: Vec<Offer>,
    #[serde(default)]
    pub others: Option<Others>,
    /// A service Kuvo knows, or one of the person's own.
    #[serde(default)]
    pub app: Option<AppDetails>,
    /// A service Kuvo doesn't know: what adding it needs.
    #[serde(default)]
    pub custom: Option<IntegrationAdded>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default, rename = "nameTaken")]
    pub name_taken: bool,
    #[serde(default)]
    pub computers: Vec<MarketComputer>,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub until: Option<f64>,
}

impl Look {
    /// It couldn't be asked: why, in the words every failure is said in.
    pub fn failed(error: &crate::Error) -> Self {
        Self { kind: Kind::Failed, title: "Kuvo couldn’t look there".into(), line: crate::accounts::said(error), ..Self::default() }
    }
}

/// A skill that can be added.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Offer {
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub line: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub from: String,
    /// Names exactly what was looked at: goes back as it came.
    pub add: Value,
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub inside: Option<String>,
    /// Whether any of it runs, under what's inside.
    #[serde(default, rename = "insideNote")]
    pub inside_note: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// Why it can't be added, where it can't.
    #[serde(default)]
    pub refused: Option<String>,
    /// Its SKILL.md, once read.
    #[serde(default)]
    pub text: Option<String>,
    /// The name it's here under, where the setup has it.
    #[serde(default)]
    pub installed: Option<String>,
    /// The name it would get, where its own is taken, and that in words.
    #[serde(default, rename = "as")]
    pub free: Option<String>,
    #[serde(default)]
    pub clash: Option<String>,
}

impl Offer {
    pub fn can_add(&self) -> bool {
        self.installed.is_none() && self.refused.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Added {
    #[serde(default)]
    pub added: Vec<AddedSkill>,
    #[serde(default)]
    pub failed: Vec<FailedSkill>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct AddedSkill {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct FailedSkill {
    #[serde(default)]
    pub name: String,
    pub title: String,
    pub message: String,
}

impl BoxClient {
    /// What `text` is, from the text alone and what's here already: answers at once.
    pub fn market_glance(&self, text: &str) -> Result<Look> {
        self.value(&Request::post(format!("{ROOT}/look"), json!({ "text": text, "first": true })))
    }

    /// Goes and looks: follows a page or a repository to its skills.
    pub fn market_look(&self, text: &str) -> Result<Look> {
        self.value(&Request::post(format!("{ROOT}/look"), json!({ "text": text })))
    }

    /// No longer looks again at a link GitHub makes it wait for.
    pub fn market_stop_looking(&self, text: &str) -> Result<Value> {
        self.value(&Request::post(format!("{ROOT}/look/stop"), json!({ "text": text })))
    }

    /// One of a list's skills in full, its SKILL.md with it.
    pub fn market_read(&self, offer: &Offer) -> Result<Look> {
        self.value(&Request::post(format!("{ROOT}/look"), json!({ "skill": offer.add })))
    }

    /// Adds what was chosen; what couldn't be says why.
    pub fn market_add(&self, offers: &[Offer]) -> Result<Added> {
        let skills: Vec<Value> = offers.iter().map(|offer| {
            let mut one = json!({ "add": offer.add, "name": offer.name });
            if let Some(free) = &offer.free {
                one["as"] = json!(free);
            }
            one
        }).collect();
        self.value(&Request::post(format!("{ROOT}/look/add"), json!({ "skills": skills })))
    }

    /// One of Kuvo's skills, added from its row: as it's offered now.
    pub fn add_listed_skill(&self, id: &str) -> Result<Value> {
        let available = self.marketplace_skill(id)?.available.ok_or_else(|| crate::Error::BadAnswer("That skill isn’t offered any more.".into()))?;
        self.add_catalog_skill(id, &available, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_computers_areas_are_the_same_two_halves() {
        let market: Market = serde_json::from_value(json!({
            "title": "Marketplace", "computers": [],
            "areas": [
                { "id": "apps", "title": "Integrations", "count": 3, "items": [
                    { "id": "notes", "title": "Notes", "summary": "Pages.", "installed": true, "added": true, "connection": "ready", "status": { "words": "Connected", "tone": "good" } },
                    { "id": "tracker", "title": "Tracker", "summary": "Issues.", "installed": true, "added": true, "connection": "sign-in" },
                    { "id": "mail", "title": "Mail", "summary": "Letters.", "actions": [{ "id": "add", "title": "Connect" }] },
                ] },
                { "id": "skills", "title": "Skills", "count": 2, "items": [
                    { "id": "release", "title": "release", "summary": "Write notes.", "installed": true, "enabled": true, "origin": "local" },
                    { "id": "triage", "title": "Triage", "summary": "Sort.", "origin": "catalog", "actions": [{ "id": "add", "title": "Install" }] },
                ] },
            ],
        })).expect("a page");
        let page = Page::from_areas(&market);
        let titles = |sections: &[Section]| sections.iter().map(|section| section.rows.iter().map(|row| row.title.clone()).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(titles(&page.yours), [vec!["Tracker", "Notes"], vec!["release"]], "what needs someone comes first");
        assert_eq!(titles(&page.browse), [vec!["Mail"], vec!["Triage"]]);
        let tracker = page.row("tracker").expect("the tracker");
        assert!(tracker.needs && tracker.action.as_ref().is_some_and(|action| action.id == "sign-in"));
        assert_eq!(page.row("triage").and_then(|row| row.action.as_ref()).map(|action| action.title.as_str()), Some("Add"));
        assert_eq!(page.row("release").and_then(|row| row.on), Some(true));
    }
}
