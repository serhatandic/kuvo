//! Apply a fresh view of Blocks to a submitted agent ask.

use super::{
    Allowance, ConfigLocation, Decision as Verdict, Effect, Policy, Rule, check, read_blocks, strictest,
};
use crate::{
    runtime::AdapterCall,
    session::{Decision, PermissionAsk, Preflight, Thread},
    session_store::SessionStore,
    turn_sink::TurnPolicy,
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::watch;

#[derive(Clone)]
pub(crate) struct Settings {
    pub home: PathBuf,
    pub location: ConfigLocation,
}

#[derive(Clone)]
pub(crate) struct TurnRules {
    pub settings: Settings,
    pub current: Policy,
    pub plan: bool,
    pub thread: Arc<dyn Thread>,
    pub remembered: watch::Sender<Vec<Allowance>>,
    pub store: SessionStore,
    pub session: String,
}

impl TurnRules {
    pub(crate) async fn verify_reply(&self, ask: &PermissionAsk) -> io::Result<()> {
        let policy = self.load(true).await?;
        let verdict = self.evaluate(policy, ask.clone(), false, true, None).await?;
        if verdict == Some(Verdict::Deny) {
            Err(io::ErrorKind::PermissionDenied.into())
        } else {
            Ok(())
        }
    }

    async fn load(&self, strict: bool) -> io::Result<Policy> {
        self.made(strict, false).await
    }

    /// `said`: with what you said yourself alone, not what its approval or its agent asks about.
    async fn made(&self, strict: bool, said: bool) -> io::Result<Policy> {
        let mut policy = self.current.clone();
        let header = self
            .store
            .read(&self.session)
            .await?
            .ok_or(io::ErrorKind::NotFound)?
            .into_fields();
        // (What its commands printed is its to read, and its subagents': no other conversation's.)
        if let Some(outputs) = crate::saved_outputs::folder(
            &crate::saved_outputs::root(&self.settings.home),
            &self.session,
        ) {
            let pattern = super::external_directory_pattern(&outputs);
            policy.agent_rules.push(Rule::new("external_directory", pattern, super::Effect::Allow));
        }
        // (Yours as they are at this moment: they're kept with the session a little later.)
        let (home, location) = (&self.settings.home, self.settings.location);
        policy.session_rules = if said {
            policy.agent_rules.retain(|rule| rule.effect == Effect::Deny);
            policy.auto_without_sandbox = false;
            super::settings::said_now(home, location, header.into()).await?
        } else {
            super::settings::rules_now(home, location, header.into()).await?
        };
        policy
            .allowed
            .extend(self.remembered.borrow().iter().cloned());
        let directory = policy.directory.clone();
        let layers = tokio::task::spawn_blocking(move || project_layers(&directory)).await?;
        let blocks = read_blocks(&self.settings.home, self.settings.location, layers).await;
        policy.blocks = if strict {
            Some(blocks.map_err(|error| {
                io::Error::other(format!(
                    "Kuvo couldn’t verify this computer’s current permissions. {error}",
                ))
            })?)
        } else {
            blocks.ok()
        };
        Ok(policy)
    }

    /// Whether its agent may run on its own, as Blocks are now.
    pub(crate) async fn approves_all(&self) -> bool {
        self.load(false)
            .await
            .is_ok_and(|policy| policy.approves_all(self.plan))
    }

    async fn resolve(
        &self,
        ask: PermissionAsk,
        native_plan: bool,
        interactive: bool,
    ) -> io::Result<Option<Verdict>> {
        let policy = self.load(false).await?;
        self.evaluate(policy, ask, native_plan, interactive, None).await
    }

    async fn evaluate(
        &self,
        mut policy: Policy,
        ask: PermissionAsk,
        native_plan: bool,
        interactive: bool,
        before: Option<usize>,
    ) -> io::Result<Option<Verdict>> {
        let plan = self.plan && !native_plan;
        let thread = self.thread.clone();
        tokio::task::spawn_blocking(move || {
            use super::Decision::Ask;
            let weighed = interactive && ask.already_weighed;
            if weighed {
                // Upstream already asked about file boundaries. Keep Blocks
                // and explicit session rules in force for the action itself.
                policy
                    .agent_rules
                    .retain(|rule| rule.effect == Effect::Deny);
            }
            let asks_first = policy.session_rules.iter().any(|rule| {
                rule.effect == Effect::Ask
                    && matches!(
                        rule.action.as_str(),
                        "edit" | "shell" | "write" | "patch" | "*"
                    )
            });
            // A Work Queue write is classified here, not by the vendor's
            // native permission hook. Treat Ask First as its default rule:
            // explicit queue rules and remembered approvals still take effect.
            let queue_write = ask.unclassified && kuvo_store::own_tools::tool(&ask.action).is_some_and(|tool| tool.starts_with("queue_"));
            if queue_write && asks_first {
                policy.agent_rules.insert(0, Rule::new(&ask.action, "*", Effect::Ask));
            }
            policy.observe_paths(&ask);
            let owns = |path: &Path| weighed || thread.owns_path(path);
            let verdict = check(&policy, &ask, plan, owns);
            // Hold the rules and observed paths fixed. A rule disappearing, for
            // example, must not let an unrelated Always settle this request.
            if verdict.is_none()
                && let Some(before) = before
            {
                policy.allowed.truncate(before);
                if check(&policy, &ask, plan, owns) != Some(Ask) {
                    return Some(Ask);
                }
            }
            if interactive
                && verdict.is_none()
                && ask.unclassified
                && !queue_write
                && asks_first
            {
                return Some(Ask);
            }
            verdict
        })
        .await
        .map_err(Into::into)
    }
}

/// The rules that aren't "allow". One that never allows what a later rule does allow some of isn't
/// the last word: it's one to ask the box about.
pub(super) fn held(policy: &Policy) -> Vec<Rule> {
    let off = |name: &str| {
        let denied = |effect| effect == Some(Effect::Deny);
        denied(strictest(policy.blocks.iter().flatten(), "skill", &[name]))
            || denied(strictest(policy.agent_rules.iter().chain(&policy.session_rules), "skill", &[name]))
    };
    let excepted = |rule: &Rule, later: &[Rule]| later.iter().any(|allows| allows.effect == Effect::Allow
        && kuvo_store::agent_rules::meet(&allows.action, &rule.action) && kuvo_store::agent_rules::meet(&allows.resource, &rule.resource));
    let mut held = Vec::new();
    for rules in [policy.blocks.as_deref().unwrap_or_default(), &policy.session_rules] {
        for (at, rule) in rules.iter().enumerate().filter(|(_, rule)| rule.effect != Effect::Allow) {
            let mut rule = rule.clone();
            if rule.effect == Effect::Deny && (rule.action == "skill" && !off(&rule.resource) || excepted(&rule, &rules[at + 1..])) {
                // (A skill is asked about by its name.)
                if rule.action != "skill" {
                    held.push(Rule::new(super::SOME_NEVER, &rule.action, Effect::Ask));
                }
                rule.effect = Effect::Ask;
            }
            held.push(rule);
        }
    }
    held
}

impl TurnPolicy for TurnRules {
    fn refuses_path(&self, ask: &PermissionAsk) -> bool {
        self.current.refuses_path(ask)
    }

    fn recheck(&self, ask: &PermissionAsk, previous: usize) -> AdapterCall<'_, bool> {
        let ask = ask.clone();
        Box::pin(async move {
            if ask.already_weighed || through_call_tool(&ask) {
                return Ok(false);
            }
            let policy = self.load(true).await?;
            let before = self.current.allowed.len() + previous;
            let remembered = policy.allowed[self.current.allowed.len()..].to_vec();
            let verdict = self.evaluate(policy, ask, false, true, Some(before)).await?;
            // Concurrent additions are fine, but the approvals we used must still stand.
            Ok(verdict.is_none() && self.remembered.borrow().starts_with(&remembered))
        })
    }

    fn for_role(&self, rules: Vec<Rule>) -> Option<Arc<dyn TurnPolicy>> {
        let mut policy = self.clone();
        policy.current.agent_rules = rules;
        Some(Arc::new(policy))
    }
    fn held(&self) -> AdapterCall<'_, Vec<Rule>> {
        Box::pin(async move {
            Ok(held(&self.load(false).await?))
        })
    }
    fn verify_reply<'a>(&'a self, ask: &'a PermissionAsk) -> AdapterCall<'a, ()> {
        Box::pin(TurnRules::verify_reply(self, ask))
    }
    fn remember(&self, ask: &PermissionAsk) {
        let saved = super::remember(ask);
        self.remembered.send_if_modified(|allowed| {
            if allowed.contains(&saved) {
                false
            } else {
                allowed.push(saved.clone());
                true
            }
        });
    }

    fn card(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionAsk> {
        Box::pin(async move {
            let mut policy = self.load(false).await?;
            let thread = self.thread.clone();
            tokio::task::spawn_blocking(move || {
                policy.observe_paths(&ask);
                super::outside_card(&policy, &ask, |path| thread.owns_path(path)).unwrap_or(ask)
            })
            .await
            .map_err(Into::into)
        })
    }

    fn said(&self) -> AdapterCall<'_, bool> {
        Box::pin(async move {
            let policy = self.made(false, true).await?;
            // (Skills aren't used by their name there, and what can't be read holds everything back.)
            Ok(policy.blocks.is_none() || policy.blocks.iter().flatten().chain(&policy.session_rules)
                .any(|rule| rule.effect != Effect::Allow && rule.action != "skill"))
        })
    }

    fn by_what_you_said(&self, ask: PermissionAsk) -> AdapterCall<'_, Preflight> {
        Box::pin(async move {
            if self.refuses_path(&ask) {
                return Ok(Preflight::PathRefused);
            }
            let policy = self.made(false, true).await?;
            Ok(match self.evaluate(policy, ask, true, false, None).await? {
                Some(Verdict::Deny) => Preflight::Deny,
                Some(Verdict::Ask) => Preflight::Ask,
                None => Preflight::NoOverride,
            })
        })
    }

    fn preflight(&self, ask: PermissionAsk, native_plan: bool) -> AdapterCall<'_, Preflight> {
        Box::pin(async move {
            if self.refuses_path(&ask) {
                return Ok(Preflight::PathRefused);
            }
            let through = through_call_tool(&ask);
            Ok(match self.resolve(ask, native_plan, false).await? {
                Some(Verdict::Deny) => Preflight::Deny,
                _ if through => Preflight::NoOverride,
                Some(Verdict::Ask) => Preflight::Ask,
                None => Preflight::NoOverride,
            })
        })
    }

    fn permission(&self, ask: &PermissionAsk) -> AdapterCall<'_, Option<Decision>> {
        let ask = ask.clone();
        Box::pin(async move {
            let weighed = ask.already_weighed;
            let through = through_call_tool(&ask);
            Ok(match self.resolve(ask, false, true).await? {
                Some(Verdict::Deny) => Some(Decision::Reject),
                _ if through => Some(Decision::Once),
                Some(Verdict::Ask) => None,
                None if weighed => None,
                None => Some(Decision::Once),
            })
        })
    }
}

/// An agent's own ask about Kuvo's call_tool isn't put to the person: the box weighs the tool it
/// runs, by this conversation's permissions, as it would a direct call to it (so no "Always" given
/// here can cover every tool behind it). Only a Block or rule denying call_tool itself holds here.
fn through_call_tool(ask: &PermissionAsk) -> bool {
    kuvo_store::own_tools::is(&ask.action, kuvo_store::own_tools::CALL)
}

pub(crate) fn project_layers(folder: &Path) -> Vec<PathBuf> {
    let mut ancestry = Vec::new();
    for directory in folder.ancestors() {
        ancestry.push(directory);
        if directory.join(".git").exists() {
            break;
        }
    }
    // Without a repository marker, this session's own folder is its project.
    if ancestry
        .last()
        .is_none_or(|directory| !directory.join(".git").exists())
    {
        ancestry.truncate(1);
    }
    ancestry
        .into_iter()
        .rev()
        .flat_map(|root| {
            [
                root.join("opencode.json"),
                root.join("opencode.jsonc"),
                root.join(".opencode/opencode.json"),
                root.join(".opencode/opencode.jsonc"),
            ]
        })
        .collect()
}
