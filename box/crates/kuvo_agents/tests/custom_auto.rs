use kuvo_agents::{
    custom_auto::{Choice, Choices, Entry, Store, Unavailable, fold},
    session::{Limit, LimitScope},
};
use std::time::{SystemTime, UNIX_EPOCH};

fn entry(provider: &str, model: &str) -> Entry {
    Entry {
        provider: provider.into(),
        model: model.into(),
        variant: None,
    }
}

#[test]
fn an_unresolved_alias_is_kept_until_the_maker_names_it() {
    let explicit = entry("claude-code", "sonnet");
    let alias = entry("claude-code", "default");
    let mut effort = alias.clone();
    effort.variant = Some("high".into());
    let entries = vec![explicit.clone(), alias, effort.clone()];
    assert_eq!(fold(entries.clone(), |_| None), entries);
    effort.model = "sonnet".into();
    assert_eq!(
        fold(entries, |entry| (entry.model == "default")
            .then(|| "sonnet".into())),
        vec![explicit, effort]
    );
}

#[test]
fn held_limits_survive_reload_and_expire_on_their_own_scope() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut choices = Choices::default();
    let a = entry("codex-cli", "first");
    let b = entry("codex-cli", "second");
    let c = entry("grok-cli", "third");
    for entry in [&a, &b, &c] {
        choices.all.push(Choice {
            entry: entry.clone(),
            account_name: entry.provider.clone(),
            model_name: entry.model.clone(),
            reason: None,
        });
    }
    let fixed = choices.hold(
        &a,
        &Limit {
            scope: LimitScope::Model,
            resets_at: Some(now + 60000),
            brief: false,
        },
    );
    let unknown = choices.hold(
        &c,
        &Limit {
            scope: LimitScope::Provider,
            resets_at: Some(now - 1),
            brief: false,
        },
    );
    store.hold(fixed.clone()).unwrap();
    store.hold(unknown.clone()).unwrap();
    let reloaded = Store::new(home.path());
    choices.refresh_limits(reloaded.read(now as i64).unwrap().limits);
    assert_eq!(choices.held_keys(), vec![a.key(), c.key()]);
    assert!(choices.held(&b).is_none());
    assert!(fixed.known && !unknown.known);
    assert!(unknown.until >= (now + 30 * 60000) as i64);
    choices.refresh_limits(reloaded.read(fixed.until + 1).unwrap().limits);
    // The persisted reader uses the supplied clock; the live selection sees only the other hold.
    assert!(choices.all[0].reason.is_none());
    assert!(matches!(choices.all[2].reason, Some(Unavailable::Held(_))));
    reloaded.clear(None, now as i64).unwrap();
    choices.refresh_limits(reloaded.read(now as i64).unwrap().limits);
    assert!(choices.all.iter().all(|choice| choice.reason.is_none()));
}
