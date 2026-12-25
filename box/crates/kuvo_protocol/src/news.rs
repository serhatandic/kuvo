//! What's new in each version, as the changelog says it (docs/releases.md, "What's new") and as
//! `kuvo/help` answers it.

use serde::{Deserialize, Serialize};

use crate::release_version::order;

/// A version without its beta part: betas have the words of the version they lead to.
pub type Base = [u64; 3];

pub fn base(version: &str) -> Option<Base> {
    order(version).map(|(numbers, _, _)| numbers)
}

pub fn named([major, minor, patch]: Base) -> String {
    format!("{major}.{minor}.{patch}")
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    /// The day it came out (`2027-02-09`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intro: Option<String>,
    #[serde(default)]
    pub moved: Vec<Moved>,
    /// What went, and what changed its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone: Option<String>,
    #[serde(default)]
    pub new: Vec<New>,
    #[serde(default)]
    pub also: Vec<Also>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Moved {
    pub what: String,
    /// Where it is now, as people find it ("Settings › Vault").
    pub place: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The place an app opens for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opens: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct New {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Also {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub lines: Vec<String>,
}

fn opens(place: &str) -> Option<&'static str> {
    Some(match place {
        "Settings › Computers" => "computers",
        "Settings › Vault" => "vault",
        "Marketplace" => "marketplace",
        "Insights" => "insights",
        _ => return None,
    })
}

impl Release {
    /// One `## 0.8.4 - 2027-02-09` section. A line it can't place is left out.
    fn read(section: &str) -> Option<Self> {
        let heading = section.lines().next()?.strip_prefix("## ")?;
        let (version, date) = heading.split_once(" - ").map_or((heading, None), |(version, date)| (version, Some(date)));
        base(version.trim())?;
        let mut release = Self {
            version: version.trim().into(),
            date: date.map(|date| date.trim().into()),
            intro: None,
            moved: vec![],
            gone: None,
            new: vec![],
            also: vec![],
        };
        let mut part = "";
        for line in section.lines().skip(1).filter(|line| !line.trim().is_empty()) {
            if let Some(heading) = line.strip_prefix("### ") {
                part = heading;
            } else if let Some(group) = line.strip_prefix("#### ") {
                release.also.push(Also { group: Some(group.into()), lines: vec![] });
            } else if let Some(said) = line.strip_prefix("- ") {
                match part {
                    "Moved" => release.moved.extend(said.split_once(" → ").map(|(what, place)| {
                        let (place, detail) = place.split_once(": ").map_or((place, None), |(place, detail)| (place, Some(detail.into())));
                        Moved { what: what.into(), place: place.into(), detail, opens: opens(place).map(str::to_owned) }
                    })),
                    "New" => release.new.extend(said.strip_prefix("**").and_then(|said| said.split_once("** ")).map(|(title, body)| New {
                        title: title.trim_end_matches('.').into(),
                        body: body.into(),
                    })),
                    "Also" => {
                        if release.also.is_empty() {
                            release.also.push(Also::default());
                        }
                        release.also.last_mut()?.lines.push(said.into());
                    }
                    _ => {}
                }
            } else {
                match part {
                    "" => release.intro = Some(line.into()),
                    "Moved" => release.gone = Some(line.into()),
                    _ => {}
                }
            }
        }
        Some(release)
    }

    pub fn base(&self) -> Base {
        base(&self.version).unwrap_or_default()
    }

    /// Whether it's worth a word by itself.
    pub fn tells(&self) -> bool {
        self.big() || !self.new.is_empty()
    }

    /// Whether things have a new place in it.
    pub fn big(&self) -> bool {
        !self.moved.is_empty()
    }
}

/// Every version in the changelog, newest first.
pub fn releases(changelog: &str) -> Vec<Release> {
    let mut sections: Vec<String> = vec![];
    for line in changelog.lines() {
        if line.starts_with("## ") {
            sections.push(String::new());
        }
        if let Some(section) = sections.last_mut() {
            section.push_str(line);
            section.push('\n');
        }
    }
    let mut releases: Vec<Release> = sections.iter().filter_map(|section| Release::read(section)).collect();
    releases.sort_by_key(|release| std::cmp::Reverse(release.base()));
    releases
}

/// What a person who hasn't seen these versions (newest first) is told by itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Due {
    /// Things have a new place: the page opens, at a start. Else only the note.
    pub page: bool,
    pub note: String,
}
