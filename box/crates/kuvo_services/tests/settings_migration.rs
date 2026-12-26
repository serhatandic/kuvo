//! Settings survive the old OpenCode config and are then independent of it.
use kuvo_services::config::{ConfigPaths, SettingsChanged, SettingsRead};
use serde_json::json;
use std::fs;

#[test]
fn a_new_computer_owns_its_defaults_before_the_first_edit_and_after_restart() {
    let home = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::for_home(home.path(), false);
    kuvo_store::settings::initialize(home.path(), false).unwrap();
    assert!(paths.owns_settings());
    assert!(matches!(paths.read_settings(), SettingsRead::Ok(values) if values.is_empty()));
    // Reading defaults must leave room for an older computer's one-time SSH seed.
    assert!(kuvo_store::settings::load(home.path(), false).unwrap().is_none());

    kuvo_store::settings::initialize(home.path(), false).unwrap();
    let restarted = ConfigPaths::for_home(home.path(), false);
    assert!(restarted.owns_settings());
    assert!(matches!(
        restarted.change_settings(&json!([{"path":["model"],"value":"test/model"}])),
        SettingsChanged::Ok(_)
    ));
    assert!(matches!(paths.read_settings(), SettingsRead::Ok(values) if values["model"] == "test/model"));
}

#[test]
fn changing_migrated_settings_does_not_change_opencode() {
    let home = tempfile::tempdir().unwrap();
    let legacy = home.path().join("config/opencode/opencode.json");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let before = br#"{"branch_prefix":"old/","permissions":[{"action":"shell","resource":"*","effect":"deny"}]}"#;
    fs::write(&legacy, before).unwrap();
    let paths = ConfigPaths::for_home(home.path(), true);
    let SettingsRead::Ok(settings) = paths.read_settings() else {
        panic!("migration did not read settings")
    };
    assert_eq!(settings["branch_prefix"], "old/");
    assert!(matches!(
        paths.change_settings(&json!([{"path":["branch_prefix"],"value":"new/"}])),
        SettingsChanged::Ok(_)
    ));
    assert_eq!(fs::read(&legacy).unwrap(), before);
    fs::write(&legacy, b"{}").unwrap();
    let SettingsRead::Ok(settings) = ConfigPaths::for_home(home.path(), true).read_settings()
    else {
        panic!("settings lost")
    };
    assert_eq!(settings["branch_prefix"], "new/");
    assert_eq!(settings["permissions"][0]["effect"], "deny");
}

#[test]
fn corrupt_legacy_settings_are_refused_and_never_overwritten() {
    let home = tempfile::tempdir().unwrap();
    let legacy = home.path().join("config/opencode/opencode.json");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    fs::write(&legacy, b"{bad").unwrap();
    // (As Kuvo starts.)
    kuvo_store::settings_store::Settings::of(home.path()).start().unwrap();
    assert!(kuvo_store::settings::initialize(home.path(), true).is_err());
    let paths = ConfigPaths::for_home(home.path(), true);
    assert!(matches!(paths.read_settings(), SettingsRead::Problem(_)));
    assert!(matches!(
        paths.change_settings(&json!([{"path":["branch_prefix"],"value":"new/"}])),
        SettingsChanged::Err { .. }
    ));
    assert_eq!(fs::read(&legacy).unwrap(), b"{bad");
    assert!(!kuvo_store::settings::are_its_own(home.path()));
    fs::write(&legacy, br#"{"branch_prefix":"recovered/"}"#).unwrap();
    let SettingsRead::Ok(settings) = ConfigPaths::for_home(home.path(), true).read_settings()
    else {
        panic!("corrected file should migrate")
    };
    assert_eq!(settings["branch_prefix"], "recovered/");
    // Kept from then on: OpenCode's start writes its own file anew.
    fs::remove_file(&legacy).unwrap();
    assert!(matches!(paths.read_settings(), SettingsRead::Ok(settings) if settings["branch_prefix"] == "recovered/"));
}

#[test]
fn projection_at_open_code_start_uses_the_current_settings_and_only_native_fields() {
    use kuvo_store::settings::{load, project_opencode};
    let home = tempfile::tempdir().unwrap();
    let legacy = home.path().join("config/opencode/opencode.json");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    fs::write(&legacy, br#"{"branch_prefix":"old/","model":"test/model","permissions":[{"action":"shell","resource":"*","effect":"deny"}]}"#).unwrap();
    let paths = ConfigPaths::for_home(home.path(), true);
    assert!(matches!(paths.change_settings(&json!([{"path":["mcp","servers","sample"],"value":{"type":"local","command":["sample"]}}])), SettingsChanged::Ok(_)));
    let before = load(home.path(), true).unwrap();
    project_opencode(home.path()).unwrap();
    let got: serde_json::Value = serde_json::from_slice(&fs::read(&legacy).unwrap()).unwrap();
    assert_eq!(
        got,
        json!({"model":"test/model","permissions":[{"action":"shell","resource":"*","effect":"deny"}],"mcp":{"servers":{"sample":{"type":"local","command":["sample"]}}}})
    );
    assert_eq!(load(home.path(), true).unwrap(), before);
}

#[test]
fn a_fresh_computers_later_opencode_config_is_not_imported() {
    let home = tempfile::tempdir().unwrap();
    kuvo_store::settings::initialize(home.path(), true).unwrap();
    let legacy = home.path().join("config/opencode/opencode.json");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    fs::write(&legacy, br#"{"branch_prefix":"opencode-only/"}"#).unwrap();
    let SettingsRead::Ok(settings) = ConfigPaths::for_home(home.path(), true).read_settings()
    else {
        panic!("fresh settings")
    };
    assert!(settings.is_empty());
}

#[test]
fn layered_settings_keep_blocks_and_replace_mcp_servers_whole() {
    use kuvo_store::settings::{load, project_opencode};
    let home = tempfile::tempdir().unwrap();
    let legacy = home.path().join("config/opencode/opencode.json");
    let comments = legacy.with_extension("jsonc");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    fs::write(&legacy, br#"{"policies":[{"name":"No secrets","effect":"deny"}],"mcp":{"servers":{"same":{"type":"remote","url":"https://old.invalid","headers":{"Authorization":"old"}}}}}"#).unwrap();
    fs::write(
        &comments,
        r#"{
      // overrides the earlier remote definition entirely
      "policies":[{"action":"tool.use","resource":"shell:make","effect":"deny"}],
      "mcp":{"servers":{"same":{"type":"local","command":["make"]}}},
      "provider":{"one":{}},
    }"#,
    )
    .unwrap();
    let paths = ConfigPaths::for_home(home.path(), true);
    let SettingsRead::Ok(settings) = paths.read_settings() else {
        panic!("couldn't migrate JSONC")
    };
    assert_eq!(settings["policies"].as_array().unwrap().len(), 2);
    assert_eq!(
        settings["mcp"]["servers"]["same"],
        json!({"type":"local","command":["make"]})
    );
    project_opencode(home.path()).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&comments).unwrap()).unwrap(),
        json!({"provider":{"one":{}}})
    );
    assert!(matches!(
        paths.change_settings(&json!([{"path":["mcp","servers","same"],"value":null}])),
        SettingsChanged::Ok(_)
    ));
    // Independent OpenCode config edits survive the next start.
    fs::write(&legacy,br#"{"model":"other/model","provider":{"other":{}},"mcp":{"servers":{"same":{"type":"remote","url":"https://old.invalid"}}}}"#).unwrap();
    let before = load(home.path(), true).unwrap();
    project_opencode(home.path()).unwrap();
    let projected: serde_json::Value = serde_json::from_slice(&fs::read(&legacy).unwrap()).unwrap();
    assert_eq!(projected["model"], "other/model");
    assert_eq!(projected["provider"], json!({"other":{}}));
    assert!(projected["mcp"]["servers"].get("same").is_none());
    assert_eq!(load(home.path(), true).unwrap(), before);
}

#[test]
fn the_opencode_projection_keeps_relative_file_references_pointing_at_the_same_file() {
    let home = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::for_home(home.path(), true);
    let server = json!({"type":"remote","url":"https://example.invalid/mcp","headers":{"Authorization":"Bearer {file:token.txt}"}});
    assert!(matches!(
        paths.change_settings(&json!([{"path":["mcp","servers","sample"],"value":server}])),
        SettingsChanged::Ok(_)
    ));
    let before = kuvo_store::settings::load(home.path(), true).unwrap();
    kuvo_store::settings::project_opencode(home.path()).unwrap();
    let projected: serde_json::Value = serde_json::from_slice(
        &fs::read(home.path().join("config/opencode/opencode.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        projected["mcp"]["servers"]["sample"]["headers"]["Authorization"],
        format!(
            "Bearer {{file:{}}}",
            home.path().join("box/token.txt").display()
        )
    );
    assert_eq!(kuvo_store::settings::load(home.path(), true).unwrap(), before);
}

#[test]
fn the_legacy_worktree_directory_string_survives_as_given() {
    let home = tempfile::tempdir().unwrap();
    let legacy = home.path().join("box/opencode.json");
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    fs::write(
        &legacy,
        br#"{"worktree":"/legacy/worktree","branch_prefix":"kept/"}"#,
    )
    .unwrap();
    let paths = ConfigPaths::for_home(home.path(), false);
    let SettingsRead::Ok(settings) = paths.read_settings() else {
        panic!("the legacy directory was refused")
    };
    assert_eq!(settings["worktree"], "/legacy/worktree");
    assert!(matches!(
        paths.change_settings(&json!([{"path":["branch_prefix"],"value":"updated/"}])),
        SettingsChanged::Ok(_)
    ));
    let SettingsRead::Ok(settings) = paths.read_settings() else {
        panic!("settings could not be read")
    };
    assert_eq!(settings["worktree"], "/legacy/worktree");
    assert_eq!(settings["branch_prefix"], "updated/");
    assert_eq!(
        fs::read(&legacy).unwrap(),
        br#"{"worktree":"/legacy/worktree","branch_prefix":"kept/"}"#
    );
}

#[test]
fn an_mcp_server_added_in_opencode_stays_when_kuvos_projection_changes() {
    use kuvo_store::settings::project_opencode;
    let home = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::for_home(home.path(), true);
    let kuvo_server = json!({"type":"local","command":["kuvo-sample"]});
    assert!(matches!(paths.change_settings(&json!([{"path":["mcp","servers","kuvo-sample"],"value":kuvo_server}])), SettingsChanged::Ok(_)));
    project_opencode(home.path()).unwrap();
    let native = home.path().join("config/opencode/opencode.json");
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&native).unwrap()).unwrap();
    let own = json!({"type":"local","command":["native-sample"]});
    config["mcp"]["servers"]["native-sample"] = own.clone();
    fs::write(&native, serde_json::to_vec(&config).unwrap()).unwrap();
    assert!(matches!(paths.change_settings(&json!([{"path":["mcp","servers","kuvo-sample"],"value":null}])), SettingsChanged::Ok(_)));
    project_opencode(home.path()).unwrap();
    let config: serde_json::Value = serde_json::from_slice(&fs::read(native).unwrap()).unwrap();
    assert_eq!(config["mcp"]["servers"], json!({"native-sample":own}));
}

#[test]
fn old_marketplace_projections_with_resolved_file_references_are_retired_exactly() {
    use kuvo_store::settings::{load, project_opencode, retire_opencode_marketplace};
    let home = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::for_home(home.path(), true);
    let recorded = json!({"type":"remote","url":"https://mcp.invalid","headers":{"Authorization":"Bearer {file:token.txt}"}});
    assert!(matches!(paths.change_settings(&json!([
        {"path":["mcp","servers","marketplace-owned"],"value":recorded},
        {"path":["mcp","servers","marketplace-edited"],"value":recorded},
    ])), SettingsChanged::Ok(_)));
    project_opencode(home.path()).unwrap();
    let own = home.path().join("config/opencode/opencode.json");
    let mut projected: serde_json::Value = serde_json::from_slice(&fs::read(&own).unwrap()).unwrap();
    assert_eq!(projected["mcp"]["servers"]["marketplace-owned"]["headers"]["Authorization"],
        format!("Bearer {{file:{}}}", home.path().join("box/token.txt").display()));
    projected["mcp"]["servers"]["marketplace-edited"]["url"] = json!("https://another.invalid");
    fs::write(&own, serde_json::to_vec(&projected).unwrap()).unwrap();
    let entries = serde_json::Map::from_iter([
        ("marketplace-owned".into(), recorded.clone()),
        ("marketplace-edited".into(), recorded),
    ]);
    let canonical = load(home.path(), true).unwrap();
    retire_opencode_marketplace(home.path(), &entries, &serde_json::Map::new()).unwrap();
    let after: serde_json::Value = serde_json::from_slice(&fs::read(&own).unwrap()).unwrap();
    assert!(after["mcp"]["servers"].get("marketplace-owned").is_none());
    assert_eq!(after["mcp"]["servers"]["marketplace-edited"], projected["mcp"]["servers"]["marketplace-edited"]);
    assert_eq!(load(home.path(), true).unwrap(), canonical);
    assert!(matches!(paths.change_settings(&json!([
        {"path":["mcp","servers","marketplace-owned"],"value":null},
        {"path":["mcp","servers","marketplace-edited"],"value":null},
    ])), SettingsChanged::Ok(_)));
    project_opencode(home.path()).unwrap();
    let next: serde_json::Value = serde_json::from_slice(&fs::read(own).unwrap()).unwrap();
    assert!(next["mcp"]["servers"].get("marketplace-owned").is_none());
    assert_eq!(next["mcp"]["servers"]["marketplace-edited"], projected["mcp"]["servers"]["marketplace-edited"]);
}
