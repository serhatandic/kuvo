//! Resources named by Kuvo's own tools. The tool itself has its own approval.
//! Use the same explicit rules and Blocks as TurnRules::by_what_you_said for
//! what it opens, including when there is no live turn (a watch).
use super::{
    Decision, Effect, Policy, Rule, check, matches_glob, on_files, same_action, settings, shell,
    turn,
};
use crate::session::PermissionAsk;
use kuvo_store::session_rules::{self, Mode};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Resources(Policy);

impl Resources {
    pub async fn load(home: &Path, session: &Value) -> io::Result<Self> {
        Self::read(home, session, None).await.map(|(rules, _)| rules)
    }

    /// The tool itself, including the conversation's current approval. Read both from
    /// the same settings, with the same project Blocks as for its resources.
    pub async fn for_tool(home: &Path, session: &Value, mac: bool) -> io::Result<(Self, Mode)> {
        Self::read(home, session, Some(mac)).await
    }

    async fn read(home: &Path, session: &Value, tool: Option<bool>) -> io::Result<(Self, Mode)> {
        let directory = session["location"]["directory"]
            .as_str()
            .or(session["directory"].as_str())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.to_owned());
        let home = home.to_owned();
        let session = session.clone();
        tokio::task::spawn_blocking(move || {
            let desktop = match tool {
                Some(mac) => mac,
                None => kuvo_os::mac_box::mac_home_checked(&home)?,
            };
            let loaded = kuvo_store::settings::load(&home, desktop)?;
            let mut blocks = Vec::new();
            let here = kuvo_store::session_rules::Here::with(&home, kuvo_store::session_rules::from_settings(loaded.as_ref(), desktop));
            if let Some(data) = loaded {
                settings::append_rules(&Value::Object(data), &mut blocks, "tool.use");
            }
            for path in turn::project_layers(&directory) {
                settings::read(&path, &mut blocks, "tool.use")?;
            }
            let mut policy = Policy::new(directory, Some(blocks));
            policy.agent_rules.clear();
            policy.person_home = kuvo_os::platform::person_home();
            policy.session_rules = settings::converted(if tool.is_some() {
                session_rules::now(&session, &here)
            } else {
                session_rules::said(&session, &here)
            });
            Ok((Self(policy), session_rules::mode(&session, &here)))
        })
        .await?
    }

    pub fn directory(&self) -> &Path {
        &self.0.directory
    }

    fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.0.blocks.iter().flatten().chain(&self.0.session_rules)
    }

    pub fn holds(&self, action: &str) -> bool {
        self.rules()
            .any(|rule| rule.effect != Effect::Allow && same_action(&rule.action, action))
    }

    pub fn decision(&self, action: &str, names: &[String]) -> Option<Decision> {
        self.with_folders(action, names, &[])
    }

    pub fn with_folders(
        &self,
        action: &str,
        names: &[String],
        folders: &[String],
    ) -> Option<Decision> {
        if !self.holds(action) && !(on_files(action) && self.holds("external_directory")) {
            return None;
        }
        let ask = PermissionAsk {
            id: String::new(),
            tool_call_id: None,
            action: action.to_owned(),
            resources: names.to_vec(),
            save: vec![],
            message: None,
            metadata: Default::default(),
            already_weighed: false,
            unclassified: false,
        };
        let mut policy = self.0.clone();
        if on_files(action) {
            if !folders.is_empty() {
                policy.allowed.push(super::Allowance {
                    action: "external_directory".into(),
                    patterns: folders.to_owned(),
                });
            }
            policy.observe_paths(&ask);
        }
        check(&policy, &ask, false, |_| false)
    }

    /// Only the matching Ask rules matter for a watch's existing consent.
    /// A change to an unrelated website or command must not pause it.
    pub fn asks_for(&self, action: &str, name: &str) -> Vec<&Rule> {
        let parts = (action == "shell").then(|| shell::split(name));
        self.rules()
            .filter(|rule| {
                rule.effect == Effect::Ask
                    && same_action(&rule.action, action)
                    && (matches_glob(&rule.resource, name)
                        || parts.as_ref().is_some_and(|parts| {
                            parts
                                .parts()
                                .iter()
                                .any(|part| matches_glob(&rule.resource, part))
                        }))
            })
            .collect()
    }
}
