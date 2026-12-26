//! A turn's input and the start of its permission policy, read from the conversation's header.
//! Neither says what it may do: that's this computer's to say too, as the turn begins and at each
//! ask (`TurnRules`). Until then it asks about everything.

use crate::{
    permissions::{Effect, Policy, Rule},
    session::{ModelRef, PermissionMode, TurnInput, TurnKind},
};
use serde_json::{Map, Value};
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

/// The turn `turn` of the conversation whose saved header is `header`, run
/// in `folder`.
pub(crate) fn turn_setup(
    _home: &Path,
    folder: PathBuf,
    header: &Map<String, Value>,
    turn: &str,
    kind: TurnKind,
) -> io::Result<(TurnInput, Policy)> {
    let model = header.get("model").unwrap_or(&Value::Null);
    let read = |key| {
        model[key]
            .as_str()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    let bad_model = || {
        io::Error::new(
            ErrorKind::InvalidInput,
            "Pick a model of an agent you've connected.",
        )
    };
    let selected = ModelRef {
        provider: read("providerID").ok_or_else(bad_model)?,
        id: read("id").ok_or_else(bad_model)?,
        variant: read("variant"),
    };
    let settings = header
        .get("metadata")
        .and_then(|meta| meta.get("kuvo"))
        .unwrap_or(&Value::Null);
    let applied = settings["applied"].as_str();
    // Plan mode is gone: a conversation stored with agent "plan" (its `agent-switched` rows still
    // read) runs as Build, as every other conversation does.
    let plan = false;
    let mut policy = Policy::new(folder, None);
    policy.person_home = kuvo_os::platform::person_home();
    policy.session_rules = vec![Rule::new("*", "*", Effect::Ask)];
    policy.auto_without_sandbox = applied == Some("auto");
    Ok((
        TurnInput {
            id: turn.to_owned(),
            kind,
            model: selected,
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan,
            start_cancel: Default::default(),
            bot: false,
        },
        policy,
    ))
}
