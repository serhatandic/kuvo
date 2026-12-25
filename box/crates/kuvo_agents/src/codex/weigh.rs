//! What Codex would run without asking anyone, put to the box where you said something about it.
//!
//! Codex asks before most steps, but not before one its own rules files allow (`~/.codex/rules`, or
//! a project's `.codex/rules`), nor before one that only looks. So where you never allow something,
//! or want to be asked about it, a hook of Kuvo's has Codex ask the box before each step, through
//! Kuvo's own tools server. A step the box says nothing about isn't taken.
//!
//! The hook is in the app-server's launch settings, never in anyone's Codex folder. Codex runs no
//! hook that isn't trusted by its hash, and says the hash itself, so it's trusted for the threads
//! that need it and costs the others nothing.

use std::{collections::HashMap, sync::{Arc, Mutex}};

use serde_json::{Map, Value, json};

use super::projection::{TOOLS_SERVER, unwrap_shell};
use crate::session::{AskSink, PermissionAsk, Preflight};

/// The first Codex that can refuse a step where a hook fails. An earlier one goes on as before.
const SINCE: &str = "0.173.0";
/// A question may wait for days. (Codex takes seconds.)
const WAITS: u64 = 30 * 24 * 60 * 60;

pub(super) fn fits(version: &str) -> bool {
    crate::program_updates::compare_versions(version, SINCE).is_ge()
}

/// The hook, as launch settings.
pub(super) fn arguments() -> [String; 2] {
    let tool = kuvo_store::own_tools::WEIGH;
    ["-c".into(), format!(
        r#"hooks.PreToolUse=[{{matcher="*",hooks=[{{type="mcp_tool",server="{TOOLS_SERVER}",tool="{tool}",input={{tool="${{tool_name}}",given="${{tool_input}}",call="${{tool_use_id}}"}},onFailure="block",timeout={WAITS}}}]}}]"#
    )]
}

/// What has a thread trust it, from the app-server's own list of hooks. None where it has no such hook.
pub(super) fn trust(listed: &Value) -> Option<Value> {
    let hooks = listed["data"].as_array()?.iter().flat_map(|folder| folder["hooks"].as_array().into_iter().flatten());
    let ours = hooks.into_iter().find(|hook| {
        hook["source"] == "sessionFlags" && hook["server"] == TOOLS_SERVER && hook["tool"] == kuvo_store::own_tools::WEIGH
    })?;
    Some(json!({ ours["key"].as_str()?: { "trusted_hash": ours["currentHash"].as_str()? } }))
}

/// Who answers for each of a conversation's threads while its turn runs. A step that nothing you said
/// holds back is answered by them at once: the conversation itself may be busy keeping what came before.
#[derive(Clone, Default)]
pub(crate) struct Answering(Arc<Mutex<HashMap<String, Arc<dyn AskSink>>>>);

impl Answering {
    fn by_thread(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<dyn AskSink>>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn answers(&self, thread: &str, sink: Arc<dyn AskSink>) {
        self.by_thread().insert(thread.to_owned(), sink);
    }

    /// Its turn is over, or being stopped.
    pub(super) fn none(&self) {
        self.by_thread().clear();
    }

    /// Whether the step may be taken with no more said. If not, it's the conversation's to answer.
    pub(crate) async fn lets_go(&self, params: &Value) -> bool {
        let sink = params["_meta"]["threadId"].as_str().and_then(|thread| self.by_thread().get(thread).cloned());
        match sink {
            Some(sink) => matches!(sink.by_what_you_said(ask(params)).await, Ok(Preflight::NoOverride)),
            None => false,
        }
    }
}

/// The step the hook asks about.
pub(super) fn ask(params: &Value) -> PermissionAsk {
    let step = &params["arguments"];
    let (tool, given) = (step["tool"].as_str().unwrap_or_default(), &step["given"]);
    let call = step["call"].as_str().unwrap_or_default();
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let (action, resources) = match tool {
        "Bash" => ("shell".to_owned(), text(&given["command"]).into_iter().collect()),
        "apply_patch" => ("edit".to_owned(), files(given["command"].as_str().unwrap_or_default())),
        "view_image" => ("read".to_owned(), text(&given["path"]).into_iter().collect()),
        _ => {
            let action = tool.strip_prefix("mcp__").map(|named| named.replacen("__", "_", 1)).unwrap_or_else(|| tool.to_owned());
            (crate::tool_relay::integration_action(&action, given).unwrap_or(action), Vec::new())
        }
    };
    PermissionAsk {
        // (The same after an update of Kuvo, which is asked again.)
        id: format!("weigh:{}:{call}", params["_meta"]["threadId"].as_str().unwrap_or_default()),
        tool_call_id: Some(call.to_owned()).filter(|call| !call.is_empty()),
        action,
        resources: if resources.is_empty() { vec!["*".into()] } else { resources },
        save: Vec::new(),
        message: None,
        metadata: Map::new(),
        already_weighed: false,
        unclassified: false,
    }
}

/// The files a patch in Codex's own format changes, a moved one's new name too.
fn files(patch: &str) -> Vec<String> {
    let named = ["*** Add File: ", "*** Update File: ", "*** Delete File: ", "*** Move to: "];
    patch.lines().filter_map(|line| named.iter().find_map(|start| line.trim().strip_prefix(start))).map(|file| file.trim().to_owned()).collect()
}

/// Whether Codex now asks (`method`, `params`) no more than what you were asked before the step.
pub(super) fn same(ask: &PermissionAsk, method: &str, params: &Value) -> bool {
    if !params["reason"].is_null() || params["itemId"].as_str() != ask.tool_call_id.as_deref() {
        return false;
    }
    match method {
        "item/commandExecution/requestApproval" => ask.action == "shell"
            && params["networkApprovalContext"].is_null() && params["additionalPermissions"].is_null()
            && params["command"].as_str().map(unwrap_shell).as_ref() == ask.resources.first(),
        "item/fileChange/requestApproval" => ask.action == "edit" && params["grantRoot"].is_null(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(tool: &str, given: Value) -> PermissionAsk {
        ask(&json!({"_meta": {"threadId": "t1"}, "name": "weigh_step", "arguments": {"tool": tool, "given": given, "call": "c1"}}))
    }

    #[test]
    fn a_step_is_asked_about_as_what_it_does() {
        let said = |ask: &PermissionAsk| (ask.action.clone(), ask.resources.clone());
        let command = step("Bash", json!({"command": "git push"}));
        assert_eq!(said(&command), ("shell".into(), vec!["git push".into()]));
        assert_eq!((command.id.as_str(), command.tool_call_id.as_deref()), ("weigh:t1:c1", Some("c1")));
        let patch = "*** Begin Patch\n*** Update File: a.txt\n*** Move to: b/c.txt\n@@\n-*** Add File: no\n+x\n*** Delete File: d.txt\n*** End Patch";
        assert_eq!(said(&step("apply_patch", json!({"command": patch}))), ("edit".into(), vec!["a.txt".into(), "b/c.txt".into(), "d.txt".into()]));
        assert_eq!(said(&step("mcp__kuvo__browser_open", json!({}))), ("kuvo_browser_open".into(), vec!["*".into()]));
    }

    /// Holds back `git push`, and asks about `rm`.
    struct Says;

    impl AskSink for Says {
        fn preflight(&self, ask: PermissionAsk, _: bool) -> crate::runtime::AdapterCall<'_, Preflight> {
            Box::pin(async move {
                Ok(match ask.resources[0].as_str() {
                    "git push" => Preflight::Deny,
                    "rm a" => Preflight::Ask,
                    "broken" => return Err(std::io::ErrorKind::Other.into()),
                    _ => Preflight::NoOverride,
                })
            })
        }
        fn permission(&self, _: PermissionAsk) -> crate::runtime::AdapterCall<'_, crate::session::PermissionReply> {
            unreachable!("the conversation asks you, not this")
        }
        fn question(&self, _: crate::session::QuestionAsk) -> crate::runtime::AdapterCall<'_, crate::session::Answer> {
            unreachable!()
        }
        fn cancel_ask<'a>(&'a self, _: &'a str) -> crate::runtime::AdapterCall<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn only_what_nothing_holds_back_is_answered_without_the_conversation() {
        let answering = Answering::default();
        let step = |thread: &str, command: &str| json!({"_meta": {"threadId": thread}, "arguments": {"tool": "Bash", "given": {"command": command}, "call": "c1"}});
        assert!(!answering.lets_go(&step("t1", "ls")).await, "nobody answers for it yet");
        answering.answers("t1", Arc::new(Says));
        for (thread, command, goes) in [("t1", "ls", true), ("t1", "git push", false), ("t1", "rm a", false), ("t1", "broken", false), ("t2", "ls", false)] {
            assert_eq!(answering.lets_go(&step(thread, command)).await, goes, "{thread} {command}");
        }
        answering.none();
        assert!(!answering.lets_go(&step("t1", "ls")).await, "its turn is over");
    }

    #[test]
    fn only_what_you_were_asked_already_is_the_same() {
        let command = step("Bash", json!({"command": "git push"}));
        let asked = |more: Value| {
            let mut params = json!({"itemId": "c1", "command": "/bin/zsh -lc 'git push'"});
            params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            same(&command, "item/commandExecution/requestApproval", &params)
        };
        assert!(asked(json!({})));
        for more in [json!({"reason": "Run it without the sandbox?"}), json!({"itemId": "c2"}), json!({"command": "git push --force"}), json!({"networkApprovalContext": {"host": "a.com"}})] {
            assert!(!asked(more.clone()), "{more}");
        }
    }

    #[test]
    fn only_kuvos_own_hook_is_trusted_and_only_by_a_codex_that_refuses_where_it_fails() {
        let hook = |source: &str, server: &str| json!({"key": format!("{source}:{server}"), "source": source, "server": server, "tool": "weigh_step", "currentHash": "sha256:1"});
        let listed = json!({"data": [{"hooks": [hook("project", "kuvo"), hook("sessionFlags", "theirs"), hook("sessionFlags", "kuvo")]}]});
        assert_eq!(trust(&listed), Some(json!({"sessionFlags:kuvo": {"trusted_hash": "sha256:1"}})));
        assert_eq!(trust(&json!({"data": [{"hooks": [hook("project", "kuvo")]}]})), None);
        assert!(fits("0.180.0") && fits("0.173.0") && !fits("0.172.9"));
    }
}
