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
    // A watch asks about its actual shell command when created.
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
/// can't be read or aren't this computer's own, what it has that holds back), its own folders kept, and the Don't Allows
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

/// What's never allowed in `session` (as it's kept) of its own, whatever your `settings` say: what it
/// brought, and, where its approval isn't kept, what else it has.
pub fn own(session: &Value, settings: &[Rule]) -> Vec<Rule> {
    let yours = held(settings, kuvo_os::platform::person_home().as_deref());
    let mut own = brought(session);
    for rule in now(session, Some(settings)) {
        if rule.holds_back() && !yours.contains(&rule) && !own.contains(&rule) {
            own.push(rule);
        }
    }
    own
}

pub use kuvo_protocol::settings_pages::permissions::is_readable;

/// Your rules as they're kept, each read by itself. What one that can't be read may be for, by what
/// it does say, is asked about, and no rule of yours is an exception to that.
pub fn read(kept: &[Value]) -> Vec<Rule> {
    let (readable, odd): (Vec<&Value>, Vec<&Value>) = kept.iter().partition(|rule| is_readable(rule));
    let mut rules: Vec<Rule> = readable.into_iter().filter_map(Rule::of).collect();
    if odd.is_empty() {
        return rules;
    }
    let person = kuvo_os::platform::person_home();
    for rule in odd {
        let of = |name: &str| rule[name].as_str().filter(|said| !said.is_empty()).unwrap_or("*");
        let ask = Rule::new(of("action"), of("resource"), "ask");
        rules.retain(|rule| rule.effect != "allow" || !crate::agent_rules::is_exception((&rule.action, &rule.resource), (&ask.action, &ask.resource), person.as_deref()));
        rules.push(ask);
    }
    rules
}

/// What a conversation's rules hold back of their own, whatever its approval asks about (`*`).
pub fn held_back(rules: &[Rule]) -> Vec<Rule> {
    rules.iter().filter(|rule| rule.holds_back() || rule.effect == "ask" && rule.resource != "*").cloned().collect()
}

/// Your rules on this computer, or none where not one can be read or they aren't its own yet (a
/// machine's are once their file is there): a conversation then goes by those it has.
pub fn yours(home: &Path, mac: bool) -> Option<Vec<Rule>> {
    let settings = crate::settings::load(home, mac).ok()?;
    from_settings(settings.as_ref(), mac)
}

/// The same decision from the settings already read for Blocks.
pub fn from_settings(settings: Option<&serde_json::Map<String, Value>>, mac: bool) -> Option<Vec<Rule>> {
    if settings.is_none() && !mac {
        return None;
    }
    let rules = settings.and_then(|settings| settings.get("permissions")).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    (rules.is_empty() || rules.iter().any(is_readable)).then(|| read(rules))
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

/// What you said yourself of those: your rules, and what's never allowed that it has besides. What
/// its approval asks about on its own isn't among them.
pub fn said(session: &Value, settings: Option<&[Rule]>) -> Vec<Rule> {
    let marks = &session["metadata"]["kuvo"];
    let kept: Vec<Rule> = session["permissions"].as_array().into_iter().flatten().filter_map(Rule::of).collect();
    let own = match settings {
        Some(_) if !marks["approval"].is_null() => brought(session),
        Some(_) => kept.into_iter().filter(Rule::holds_back).collect(),
        None => held_back(&kept),
    };
    let mut said = held(settings.unwrap_or_default(), kuvo_os::platform::person_home().as_deref());
    let more: Vec<Rule> = own.into_iter().filter(|rule| !said.contains(rule)).collect();
    said.extend(more);
    said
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
    let settings = settings.map_or_else(|| held_back(current), <[Rule]>::to_vec);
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
    fn what_you_said_is_told_from_what_its_approval_asks() {
        let yours = [shell("git push *", "ask"), shell("rm *", "deny")];
        let session = json!({"permissions": rules(Approval::AskFirst, &[], &[], Some(&yours)), "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst", "held": [shell("scp *", "deny")]}}});
        let told = said(&session, Some(&yours));
        assert_eq!(["ls", "git push", "rm a", "scp a"].map(|line| says(&told, line)), [None, Some("ask"), Some("deny"), Some("deny")]);
        assert!(said(&json!({"permissions": rules(Approval::AskFirst, &[], &[], Some(&[])), "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst"}}}), Some(&[])).is_empty());
        // One without an approval of its own has what it never allows besides.
        assert_eq!(says(&said(&json!({"permissions": [shell("*", "ask"), shell("dd *", "deny")]}), Some(&yours)), "dd a"), Some("deny"));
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
    fn what_a_session_never_allows_of_its_own_is_told_from_yours() {
        let (push, rm, scp) = (shell("git push *", "deny"), shell("rm *", "deny"), shell("scp *", "deny"));
        let yours = std::slice::from_ref(&push);
        let without = json!({"permissions": [shell("*", "ask"), rm, push]});
        assert_eq!(own(&without, yours), [rm.clone()]);
        // (What an approval's rules have besides is one of yours from before.)
        let with = json!({"permissions": rules(Approval::AskFirst, &[], &[scp.clone()], Some(&[push.clone(), rm])), "metadata": {"kuvo": {"approval": "askFirst", "applied": "askFirst", "held": [scp]}}});
        assert_eq!(own(&with, yours), [scp.clone()]);
    }

    // By hand, or by a newer Kuvo: one that can't be read takes none of the others with it.
    #[test]
    fn each_of_your_rules_is_read_by_itself_and_one_that_cant_be_holds_back_what_it_names() {
        let home = tempfile::tempdir().unwrap();
        let yours = |rules: Value| {
            crate::settings::save(home.path(), json!({"permissions": rules}).as_object().unwrap()).unwrap();
            super::yours(home.path(), true)
        };
        let now = |rules: Value| rules_of(&yours(rules).expect("some can be read"));
        fn rules_of(settings: &[Rule]) -> Vec<Rule> {
            rules(Approval::FullAccess, &[], &[], Some(settings))
        }
        let good = [shell("git push *", "deny"), shell("npm *", "allow"), shell("make *", "allow"), shell("rm *", "ask")];
        let lines = ["git push", "npm test", "make all", "rm a", "ls"];
        for odd in [json!({"action": "shell", "resource": "npm publish *", "effect": ""}), json!({"action": "shell", "resource": "npm publish *"}), json!({"action": "shell", "resource": "npm publish *", "effect": 4}), json!({"resource": "npm publish *", "effect": "deny"})] {
            let rules = now(json!([good[0], odd, good[1], good[2], good[3]]));
            assert_eq!(lines.map(|line| says(&rules, line)), [Some("deny"), Some("allow"), Some("allow"), Some("ask"), None], "{odd}");
            assert_eq!(says(&rules, "npm publish now"), Some("ask"), "{odd}");
        }
        // One that doesn't say which is for all of them.
        for odd in [json!({"action": "shell", "effect": "deny"}), json!({"action": "shell", "resource": "", "effect": "deny"}), json!({"action": "shell", "resource": ["npm", "make"], "effect": "deny"})] {
            assert_eq!(lines.map(|line| says(&now(json!([good[0], good[1], odd])), line).map(str::to_owned)), [Some("deny"), Some("ask"), Some("ask"), Some("ask"), Some("ask")].map(|effect| effect.map(str::to_owned)), "{odd}");
        }
        let rules = now(json!([good[0], good[1], "words"]));
        assert!(rules.iter().any(|rule| rule.action == "*" && rule.resource == crate::agent_rules::EVERYTHING && rule.effect == "ask"), "{rules:?}");
        assert!(!rules.contains(&good[1]));
        // Where none can be read, a session goes by those it has; and no rules are no rules.
        assert_eq!(yours(json!([{"action": "shell"}, null])), None);
        assert_eq!(yours(json!([])), Some(Vec::new()));
    }

    #[test]
    fn a_session_whose_approval_changes_while_yours_cant_be_read_keeps_what_you_hold_back() {
        let kept = rules(Approval::AskFirst, &[], &[], Some(&[shell("rm *", "ask"), shell("git push *", "deny"), shell("npm *", "allow")]));
        let free = rules(Approval::FullAccess, &kept, &[], None);
        assert_eq!(["rm a", "git push", "npm test", "ls"].map(|line| says(&free, line)), [Some("ask"), Some("deny"), None, None]);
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
