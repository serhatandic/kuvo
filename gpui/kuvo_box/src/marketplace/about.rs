//! What the page of one skill or integration says over its body (`about` on its details): whose
//! it is, its facts, and what holds for it now. The box writes all of it.

use serde::Deserialize;

use super::{AppDetails, MarketItem, SkillDetails};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct About {
    pub title: String,
    /// Under the title: whose it is, or what it is.
    #[serde(default)]
    pub line: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub facts: Vec<Fact>,
    /// A newer version is out, and whether it changes what agents are told.
    #[serde(default)]
    pub update: Option<String>,
    /// Someone has to sign in, and what that means for the agents.
    #[serde(default)]
    pub needs: Option<String>,
    /// It's off everywhere, and what's kept meanwhile.
    #[serde(default)]
    pub off: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Fact {
    pub name: String,
    pub value: String,
    /// Quieter, under the value.
    #[serde(default)]
    pub under: Option<String>,
    #[serde(default)]
    pub link: Option<String>,
}

impl Fact {
    fn new(name: &str, value: impl Into<String>) -> Self {
        Self { name: name.into(), value: value.into(), ..Self::default() }
    }
}

impl SkillDetails {
    /// COMPAT(2027-03-22): a computer whose Kuvo says no `about`: as much as its card says.
    pub fn told(&self) -> About {
        if let Some(about) = &self.about {
            return about.clone();
        }
        let item = &self.item;
        let repository = item.source.as_ref().and_then(|source| source.get("repository")).and_then(|repository| repository.as_str());
        let mut facts = Vec::new();
        if let Some(repository) = repository {
            facts.push(Fact { link: Some(format!("https://github.com/{repository}")), ..Fact::new("From", format!("github.com/{repository}")) });
        }
        if let Some(place) = item.detail.as_ref().filter(|place| !place.is_empty()) {
            facts.push(Fact::new("Where", place));
        }
        About {
            title: item.title.clone(),
            line: repository.and_then(|repository| repository.split_once('/')).map(|(owner, _)| format!("by {owner}")).unwrap_or_default(),
            description: item.summary.clone(),
            icon: Some(if repository.is_some() { "folder" } else { "sparkle" }.into()),
            facts,
            update: self.available.as_ref().filter(|_| item.installed).map(|_| "There’s a newer version.".into()),
            ..About::default()
        }
    }
}

impl AppDetails {
    /// COMPAT(2027-03-22): as [`SkillDetails::told`].
    pub fn told(&self) -> About {
        self.about.clone().unwrap_or_else(|| about_app(&self.item, self.url.as_deref()))
    }
}

/// What's known of an integration from its row, till its details are read.
pub fn about_app(item: &MarketItem, url: Option<&str>) -> About {
    let mut facts = Vec::new();
    let address = item.address.as_deref().filter(|address| !address.is_empty()).or(url);
    if let Some(address) = address.filter(|_| !item.is_local()) {
        facts.push(Fact::new("Address", address.trim_start_matches("https://")));
    }
    if let Some(computer) = item.computer_name.as_ref().filter(|_| item.is_local()) {
        facts.push(Fact::new("Runs on", computer));
    }
    About {
        title: item.title.clone(),
        line: item.summary.clone(),
        icon: Some(if item.is_local() { "terminal" } else { "globe" }.into()),
        picture: item.logo.clone(),
        facts,
        ..About::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_page_says_what_an_older_computers_card_does() {
        let skill: SkillDetails = serde_json::from_value(json!({
            "id": "review-ui", "title": "review-ui", "summary": "Check a screen.", "installed": true, "origin": "github",
            "source": { "repository": "acme/kit", "path": "skills/review-ui" },
            "available": { "version": "", "revision": "r2" },
        })).expect("details");
        let told = skill.told();
        assert_eq!((told.line.as_str(), told.facts[0].value.as_str()), ("by acme", "github.com/acme/kit"));
        assert_eq!(told.update.as_deref(), Some("There’s a newer version."));
        let app: AppDetails = serde_json::from_value(json!({ "id": "tracker", "title": "Tracker", "summary": "Issues.", "url": "https://mcp.tracker.example" })).expect("details");
        assert_eq!(app.told().facts, [Fact::new("Address", "mcp.tracker.example")]);
    }
}
