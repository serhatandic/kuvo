//! The Help menu and What's New (`kuvo/help`): this computer's Kuvo version, where the menu's
//! links open, and what's new in each version (`news.rs`), told by itself once (`kuvo/help/seen`).

use std::{io, path::Path, sync::Arc};

use http::StatusCode;
use kuvo_peers::{session::ComputerKind, setup_lists::Reader};
use kuvo_protocol::routes::{get_kuvo_help, post_kuvo_help_seen};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::home::Home;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::json;

use super::news::{self, Ask, News, Other};

const DOCS: &str = "https://www.kuvo.run/code/docs/";
const REPOSITORY: &str = "https://github.com/serhatandic/kuvo";

/// The kinds of computer a feedback form may name: nothing that tells one from another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum System {
    Mac,
    Linux,
    Windows,
}

impl System {
    fn of(kind: ComputerKind, said: Option<&str>) -> Option<Self> {
        let said = said.map(str::to_ascii_lowercase);
        match (kind, said.as_deref()) {
            (ComputerKind::Mac, _) => Some(Self::Mac),
            (_, Some(said)) if said.starts_with("macos") => Some(Self::Mac),
            (_, Some(said)) if said.starts_with("windows") => Some(Self::Windows),
            (_, Some(_)) => Some(Self::Linux),
            (_, None) => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Mac => "Mac",
            Self::Linux => "Linux",
            Self::Windows => "Windows",
        }
    }
}

/// A new issue on the public repository, its environment filled in: the version and the kinds
/// of computer in the setup, in that order ("Kuvo 0.8.0 · Mac, Linux").
fn feedback(version: &str, systems: &[System]) -> String {
    let mut kinds: Vec<System> = systems.to_vec();
    kinds.sort();
    kinds.dedup();
    let kinds: Vec<&str> = kinds.into_iter().map(System::name).collect();
    let mut environment = format!("Kuvo {version}");
    if !kinds.is_empty() {
        environment.push_str(" · ");
        environment.push_str(&kinds.join(", "));
    }
    format!("{REPOSITORY}/issues/new?template=feedback.yml&environment={}", utf8_percent_encode(&environment, NON_ALPHANUMERIC))
}

#[derive(Clone)]
struct Help {
    home: Home,
    peers: Reader,
    news: Arc<News>,
}

impl Help {
    /// This computer's released version (none for a build that isn't one).
    fn version(&self) -> Option<String> {
        let view = self.peers.view();
        view.running_version()
            .map(str::to_owned)
            .or_else(|| kuvo_keeper::update_status::version(&self.home).ok().flatten())
    }

    fn answer(&self, app: Option<&str>, ask: Ask) -> serde_json::Value {
        let version = self.version();
        let told = self.news.shown(version.as_deref(), app, ask);
        let view = self.peers.view();
        let systems: Vec<System> = view.systems().into_iter().filter_map(|(kind, said)| System::of(kind, said)).collect();
        let versions = view.member_versions();
        let others: Vec<Other> = view
            .roster
            .members
            .iter()
            .map(|member| Other {
                name: &member.name,
                version: versions.iter().find(|(key, _)| *key == member.key).and_then(|(_, version)| *version),
                connected: view.relay_connected && !view.away(&member.key),
            })
            .collect();
        let shown = version.clone().unwrap_or_else(|| "dev".to_owned());
        let newest = told.releases.first();
        let mut news = json!({
            "version": newest.map_or(&shown, |release| &release.version),
            // COMPAT(2027-03-11): An app from before the What's New page lists these in its own sheet.
            "highlights": newest.map_or(&[][..], |release| &release.new),
            "releases": told.releases,
        });
        for (name, value) in [("had", json!(told.had)), ("behind", json!(news::behind(version.as_deref(), &others))), ("due", json!(told.due))] {
            if !value.is_null() {
                news[name] = value;
            }
        }
        json!({
            "feedbackForm": true,
            "version": shown,
            "links": {
                "changelog": format!("{REPOSITORY}/blob/main/CHANGELOG.md"),
                "docs": DOCS,
                "feedback": feedback(&shown, &systems),
            },
            "news": news,
        })
    }
}

/// The version of the app that asks, in the route's query (none from an app before 0.8.0).
fn app(path: &str) -> Option<&str> {
    path.split_once('?')?.1.split('&').find_map(|parameter| parameter.strip_prefix("app="))
}

fn internal(error: impl std::fmt::Display) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

pub fn register(home: &Path, peers: Reader, routes: &mut Registry) -> io::Result<()> {
    let home = Home::new(home.to_owned())?;
    let help = Help { news: Arc::new(News::new(home.clone(), kuvo_store::now_ms_u64())), home, peers };
    let reading = help.clone();
    routes.register::<get_kuvo_help::Spec, _, _>(Access::Any, move |call| {
        let answer = reading.answer(app(&call.request.path), Ask::Look);
        std::future::ready(serde_json::from_value(answer).map(RouteReply::json::<200>).map_err(internal))
    });
    routes.register::<post_kuvo_help_seen::Spec, _, _>(Access::Any, move |call| {
        #[derive(Deserialize)]
        struct Given {
            version: String,
        }
        let answer = serde_json::from_slice::<Given>(&call.request.body)
            .map_err(|_| Refusal::new(StatusCode::BAD_REQUEST, "Say which version What's New was shown for."))
            .and_then(|given| {
                // (What was shown is another version's once this computer has updated: that one is still to tell.)
                let ask = if help.version() == Some(given.version) { Ask::Claim } else { Ask::Look };
                let mut answer = help.answer(app(&call.request.path), ask);
                if ask == Ask::Look && let Some(news) = answer["news"].as_object_mut() {
                    news.remove("due");
                }
                serde_json::from_value(answer).map(RouteReply::json::<200>).map_err(internal)
            });
        std::future::ready(answer)
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_names_the_version_and_the_kinds_of_computer_once_each() {
        let systems = [System::Linux, System::Mac, System::Windows, System::Linux];
        assert_eq!(
            feedback("0.8.0", &systems),
            "https://github.com/serhatandic/kuvo/issues/new?template=feedback.yml&environment=Kuvo%200%2E8%2E0%20%C2%B7%20Mac%2C%20Linux%2C%20Windows"
        );
        assert_eq!(System::of(ComputerKind::Machine, Some("Ubuntu 24.04 LTS")), Some(System::Linux));
        assert_eq!(System::of(ComputerKind::Machine, Some("macOS 26.1")), Some(System::Mac));
        assert_eq!(System::of(ComputerKind::Machine, Some("Windows")), Some(System::Windows));
        assert_eq!(System::of(ComputerKind::Machine, None), None);
    }

    #[test]
    fn the_app_s_version_is_read_from_the_query() {
        assert_eq!(app("kuvo/help?app=0.8.0-beta.3"), Some("0.8.0-beta.3"));
        assert_eq!(app("kuvo/help/seen?x=1&app=0.8.0"), Some("0.8.0"));
        assert_eq!(app("kuvo/help"), None);
    }
}
