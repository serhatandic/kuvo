//! The rules a conversation goes by: its approval's, its own folders', and yours (Settings ›
//! Permissions). They're kept with it, made again as yours change. What decides an ask makes them
//! from yours as they are at that moment (`now`), so nothing is asked, allowed or refused by old ones.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How much a conversation's agent does on its own, least first.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Approval {
    AskFirst,
    AcceptEdits,
    Auto,
    FullAccess,
}

impl Approval {
    pub fn of(value: &Value) -> Option<Self> {
        Self::deserialize(value).ok()
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::AskFirst => "askFirst",
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::FullAccess => "fullAccess",
        }
    }

    /// Whether rules made for it ask before commands (Ask First and Accept Edits do).
    pub fn asks_before_commands(self) -> bool {
        matches!(self, Self::AskFirst | Self::AcceptEdits)
    }
}

/// One of the engine's rules: what it's for, where, and what it does (`allow`, `ask`, `deny`, or
/// one a newer engine has, held back as a deny is, and kept as it is).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Rule {
    pub action: String,
    pub resource: String,
    pub effect: String,
}

impl Rule {
    pub fn new(action: &str, resource: &str, effect: &str) -> Self {
        Self {
            action: action.into(),
            resource: resource.into(),
            effect: effect.into(),
        }
    }

    /// A rule as the engine has it, or none for what isn't one.
    pub fn of(value: &Value) -> Option<Self> {
        let rule = Self::deserialize(value).ok()?;
        (!rule.effect.is_empty()).then_some(rule)
    }

    /// Every one of `values` a rule, or none.
    pub fn all(values: &[Value]) -> Option<Vec<Self>> {
        values.iter().map(Self::of).collect()
    }

    /// What it holds back: Don't Allow, or one this box doesn't know.
    pub fn holds_back(&self) -> bool {
        self.effect != "allow" && self.effect != "ask"
    }

    /// A folder a conversation may work in, of its own: not one Settings allows.
    pub fn is_particular(&self) -> bool {
        self.action == "external_directory" && self.effect == "allow" && self.resource != "*" && !crate::agent_rules::is_yours(&self.resource)
    }

    fn is_outside(&self) -> bool {
        self.action == "external_directory" && self.resource == "*"
    }
}

/// What Ask First asks about.
const ASK_FIRST: &[&str] = &[
    "edit",
    "write",
    "patch",
    "shell",
    "webfetch",
    "external_directory",
    "kuvo_browser_save_pdf",
    "kuvo_browser_upload",
    "kuvo_watch_for_change",
];
const EDITS: &[&str] = &["edit", "write", "patch"];

/// What Auto and Full Access never hold the agent for: reading a `.env` and carrying on after the
/// same call again and again.
pub fn never_held() -> [Rule; 3] {
    [
        Rule::new("read", "*.env", "allow"),
        Rule::new("read", "*.env.*", "allow"),
        Rule::new("doom_loop", "*", "allow"),
    ]
}

pub fn asks_for(rules: &[Rule], action: &str) -> bool {
    rules
        .iter()
        .any(|rule| rule.action == action && rule.resource == "*" && rule.effect == "ask")
}

/// A conversation's rules made again from its approval (it asks first where it asks before
/// commands), with its own folders, and your own rules in Settings › Permissions (`settings`) as
/// they are now, which hold in every mode.
pub fn refreshed_rules(current: &[Rule], settings: &[Rule]) -> Vec<Rule> {
    let person = kuvo_os::platform::person_home();
    let held = held(settings, person.as_deref());
    let mut made: Vec<Rule> = if asks_for(current, "shell") {
        let everywhere = settings
            .iter()
            .rev()
            .find(|rule| rule.is_outside())
            .is_some_and(|rule| rule.effect == "allow");
        ASK_FIRST
            .iter()
            .filter(|action| everywhere || **action != "external_directory")
            .map(|action| Rule::new(action, "*", "ask"))
            .collect()
    } else {
        Vec::new()
    };
    // (Rules made before Settings' folders were told from its own have those spelled as its own.)
    let same = |rules: &[Rule], own: &Rule| {
        rules.iter().any(|rule| rule.action == own.action && rule.resource.strip_suffix('*') == Some(&own.resource))
    };
    made.extend(
        current
            .iter()
            .filter(|rule| rule.is_particular() && (same(current, rule) || !same(&held, rule)))
            .cloned(),
    );
    made.extend(held);
    made
}

/// Whether rules are still the ones the box made for `applied`.
pub fn made_for(rules: &[Rule], applied: Approval) -> bool {
    applied.asks_before_commands() == asks_for(rules, "shell")
        && !(applied == Approval::AcceptEdits && asks_for(rules, "edit"))
}

/// The rules a conversation runs with for `approval`: made with your `settings` (or, where they
/// aren't this computer's own, the Don't Allows it has), its own folders kept, and the Don't Allows
/// it brought from its lead's computer (`held`) last.
pub fn rules(approval: Approval, current: &[Rule], held: &[Rule], settings: Option<&[Rule]>) -> Vec<Rule> {
    let made = made(approval, current, settings);
    let more: Vec<Rule> = held.iter().filter(|rule| rule.holds_back() && !made.contains(rule)).cloned().collect();
    made.into_iter().chain(more).collect()
}

/// What `session` (as it's kept) brought from its lead's computer that's never allowed.
pub fn brought(session: &Value) -> Vec<Rule> {
    let held = session["metadata"]["kuvo"]["held"].as_array();
    held.into_iter().flatten().filter_map(Rule::of).filter(Rule::holds_back).collect()
}

/// Your rules on this computer, or none where they can't be read or aren't its own yet (a machine's
/// are once their file is there).
pub fn yours(home: &Path, mac: bool) -> Option<Vec<Rule>> {
    let settings = crate::settings::load(home, mac).ok()?;
    if settings.is_none() && !mac {
        return None;
    }
    let settings = settings.unwrap_or_default();
    let rules = settings.get("permissions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    Some(Rule::all(rules).unwrap_or_default())
}

/// The rules `session` (as it's kept) goes by now, with your `settings` as they are.
pub fn now(session: &Value, settings: Option<&[Rule]>) -> Vec<Rule> {
    let kept: Vec<Rule> = session["permissions"].as_array().into_iter().flatten().filter_map(Rule::of).collect();
    let Some(settings) = settings else { return kept };
    let marks = &session["metadata"]["kuvo"];
    match (Approval::of(&marks["approval"]), Approval::of(&marks["applied"])) {
        (Some(_), Some(applied)) if made_for(&kept, applied) => rules(applied, &kept, &brought(session), Some(settings)),
        _ => holding(kept, settings),
    }
}

/// One whose approval isn't kept: what you hold back holds there too, and what's allowed is what it
/// has. What's never allowed stays last.
fn holding(mut kept: Vec<Rule>, settings: &[Rule]) -> Vec<Rule> {
    let person = kuvo_os::platform::person_home();
    let yours = held(settings, person.as_deref());
    if yours.iter().all(|rule| rule.effect == "allow" || kept.contains(rule)) {
        return kept;
    }
    let more: Vec<Rule> = yours.into_iter().filter(|rule| rule.effect != "allow" || kept.contains(rule)).collect();
    let never: Vec<Rule> = kept.iter().filter(|rule| rule.holds_back()).cloned().collect();
    kept.extend(more.into_iter().chain(never));
    kept
}

fn held(settings: &[Rule], person: Option<&Path>) -> Vec<Rule> {
    crate::agent_rules::held(settings.iter().map(|rule| (rule.action.as_str(), rule.resource.as_str(), rule.effect.as_str())), person)
        .into_iter().map(|rule| Rule { action: rule.action, resource: rule.resource, effect: rule.effect }).collect()
}

fn made(approval: Approval, current: &[Rule], settings: Option<&[Rule]>) -> Vec<Rule> {
    let settings = settings.map(<[Rule]>::to_vec).unwrap_or_else(|| {
        current
            .iter()
            .filter(|rule| rule.holds_back())
            .cloned()
            .collect()
    });
    let start: Vec<Rule> = approval
        .asks_before_commands()
        .then(|| Rule::new("shell", "*", "ask"))
        .into_iter()
        .chain(current.iter().filter(|rule| rule.action == "external_directory" && rule.effect == "allow" && rule.resource != "*").cloned())
        .collect();
    let mut made = refreshed_rules(&start, &settings);
    if approval == Approval::AcceptEdits {
        for rule in &mut made {
            if EDITS.contains(&rule.action.as_str())
                && rule.resource == "*"
                && rule.effect == "ask"
            {
                rule.effect = "allow".into();
            }
        }
    }
    if approval == Approval::Auto
        && settings
            .iter()
            .rev()
            .find(|rule| rule.is_outside())
            .is_some_and(|rule| rule.effect == "ask")
    {
        for rule in &mut made {
            if rule.is_outside() && rule.effect == "allow" {
                rule.effect = "ask".into();
            }
        }
    }
    if approval == Approval::FullAccess {
        made.insert(0, Rule::new("external_directory", "*", "allow"));
    }
    if matches!(approval, Approval::Auto | Approval::FullAccess) {
        made.splice(0..0, never_held());
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shell(line: &str, effect: &str) -> Rule {
        Rule::new("shell", line, effect)
    }

    fn says<'a>(rules: &'a [Rule], line: &str) -> Option<&'a str> {
        rules.iter().rev().find(|rule| rule.action == "shell" && crate::skills::matches_glob(&rule.resource, line)).map(|rule| rule.effect.as_str())
    }

    #[test]
    fn a_session_goes_by_your_rules_as_they_are_now() {
        let before = [shell("git *", "allow"), shell("rm *", "deny")];
        let kept = rules(Approval::AskFirst, &[], &[], Some(&before));
        let session = json!({"permissions": kept, "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst", "held": [shell("scp *", "deny")]}}});
        let after = [shell("git push *", "deny"), shell("npm test", "allow")];
        let now = now(&session, Some(&after));
        assert_eq!(["git push", "npm test", "git log", "rm a", "scp a"].map(|line| says(&now, line)), [Some("deny"), Some("allow"), Some("ask"), Some("ask"), Some("deny")]);
        // (As it's kept once it's made again.)
        assert_eq!(now, rules(Approval::AskFirst, &kept, &brought(&session), Some(&after)));
        // Where your rules can't be read, it goes by those it has.
        assert_eq!(super::now(&session, None), kept);
    }

    #[test]
    fn one_without_an_approval_of_its_own_is_allowed_no_more_by_them() {
        let kept = [shell("*", "ask"), shell("git *", "allow"), shell("rm *", "deny")];
        let session = json!({"permissions": kept});
        assert_eq!(now(&session, Some(&[shell("git *", "allow"), shell("rm *", "deny")])), kept);
        let now = now(&session, Some(&[shell("rm *", "allow"), shell("npm *", "allow"), shell("git push *", "deny")]));
        assert_eq!(["git push", "git log", "rm a", "npm test"].map(|line| says(&now, line)), [Some("deny"), Some("allow"), Some("deny"), Some("ask")]);
    }

    #[test]
    fn thousands_of_your_rules_are_made_anew_for_each_ask_in_no_time() {
        let many: Vec<Rule> = (0..2000).map(|at| shell(&format!("npm run part-{at} *"), "allow")).chain([shell("npm publish *", "ask"), shell("git push *", "ask")]).collect();
        let session = json!({"permissions": rules(Approval::AskFirst, &[], &[], Some(&many)), "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst"}}});
        let from = std::time::Instant::now();
        assert!(now(&session, Some(&many)).len() > 2000);
        println!("2,000 rules made anew in {:?}", from.elapsed());
    }
}
