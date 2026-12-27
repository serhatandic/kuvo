use super::*;

async fn picker_answer(models: Vec<Value>) -> Value {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let list = LocalSessions::start(engine.clone());
    let accounts = vec![
        json!({"id":"openai","name":"OpenAI"}),
        json!({"id":"google","name":"Google"}),
    ];
    kept::keep(
        home.path(),
        &kept::Raw {
            providers: accounts.clone(),
            accounts,
            models,
            fallback: Some(Value::Null),
        },
    );
    engine.offered_here(&list, None, false).await.unwrap()
}

fn model(name: &str, released: i64) -> Value {
    json!({"providerID":"openai", "id":name.to_lowercase().replace(' ', "-"),
           "name":name, "time":{"released":released}})
}

fn names(answer: &Value) -> Vec<&str> {
    answer["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn providers_keep_their_own_identity_under_opencode() {
    let answer = picker_answer(vec![
        json!({"providerID":"google","id":"gemini"}),
        model("GPT", 1),
    ])
    .await;
    let providers = answer["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 2);
    for (provider, (id, name)) in providers
        .iter()
        .zip([("openai", "OpenAI"), ("google", "Google")])
    {
        assert_eq!(provider["id"], id);
        assert_eq!(
            provider["group"],
            json!({"id":"opencode","name":"OpenCode","heading":format!("{name} · through OpenCode")})
        );
    }
}

#[tokio::test]
async fn general_models_precede_specialties_even_when_only_the_family_identifies_them() {
    let mut specialized = model("Shield", 7);
    specialized["family"] = json!("llama-safety");
    let answer = picker_answer(vec![
        model("GPT Healthcare Fast", 9),
        model("GPT Healthcare", 8),
        specialized,
        model("GPT Cyber", 6),
        model("Translation", 5),
        model("GPT 5", 1),
        model("GPT 6", 2),
    ])
    .await;
    assert_eq!(
        names(&answer),
        [
            "GPT 6",
            "GPT 5",
            "GPT Healthcare",
            "GPT Healthcare Fast",
            "Shield",
            "GPT Cyber",
            "Translation"
        ]
    );
}

#[tokio::test]
async fn a_speed_stays_with_its_base_even_when_it_was_released_later() {
    let answer = picker_answer(vec![
        model("Sol Ultrafast", 7),
        model("Sol Flex", 6),
        model("Sol Fast", 5),
        model("Astra", 4),
        model("Sol", 3),
        model("Luna", 2),
    ])
    .await;
    assert_eq!(
        names(&answer),
        [
            "Astra",
            "Sol",
            "Sol Fast",
            "Sol Flex",
            "Sol Ultrafast",
            "Luna"
        ]
    );
}

#[test]
fn agent_lists_keep_speeds_together_and_specialties_last_without_release_dates() {
    let account = crate::ModelAccount {
        provider: "codex-cli".into(),
        kind: "codex".into(),
        id: "default".into(),
        name: "Codex".into(),
        short_name: "Codex".into(),
        label: None,
        signed_in_as: None,
        plan: None,
        installed: true,
        signed_in: true,
        complete: true,
        removed: false,
        state: None,
    };
    let models = ["GPT-6 Cyber", "GPT-5", "GPT-6 Fast", "GPT-6"].map(|name| crate::AgentModel {
        provider: account.provider.clone(),
        id: name.into(),
        name: name.into(),
        aliases: vec![],
        efforts: vec![],
        default_effort: None,
        speeds: vec![],
        hidden: false,
        retiring: false,
        provisional: false,
    });
    let catalog = crate::AgentCatalog {
        accounts: vec![account],
        models: models.into(),
        unavailable: vec![],
        generations: Default::default(),
    };
    let rows = catalog.models().collect::<Vec<_>>();
    assert_eq!(
        names(&json!({"models":rows})),
        ["GPT-6", "GPT-6 Fast", "GPT-5", "GPT-6 Cyber"]
    );
}

struct Agents;

impl crate::AgentModelSource for Agents {
    fn catalog(&self, _: bool) -> crate::CatalogRead<'_, crate::AgentCatalog> {
        Box::pin(async {
            let account = |provider: &str, name: &str| crate::ModelAccount {
                provider: provider.into(),
                kind: provider.trim_end_matches("-cli").into(),
                id: "default".into(),
                name: name.into(),
                short_name: name.into(),
                label: None,
                signed_in_as: Some(name.into()),
                plan: None,
                installed: true,
                signed_in: true,
                complete: true,
                removed: false,
                state: None,
            };
            let model = |provider: &str, id: &str, name: &str, retiring: bool| crate::AgentModel {
                provider: provider.into(),
                id: id.into(),
                name: name.into(),
                aliases: vec![],
                efforts: vec![],
                default_effort: None,
                speeds: vec![],
                hidden: false,
                retiring,
                provisional: false,
            };
            Ok(crate::AgentCatalog {
                accounts: vec![account("claude-code", "Claude Code"), account("codex-cli", "Codex")],
                models: vec![model("claude-code", "opus", "Opus", false), model("codex-cli", "gpt-6", "GPT-6", false), model("codex-cli", "old", "Old", true)],
                unavailable: vec![],
                generations: Default::default(),
            })
        })
    }

    fn session_folder<'a>(&'a self, id: &'a str) -> crate::CatalogRead<'a, Option<String>> {
        Box::pin(async move {
            Ok(match id {
                "ses_primary" | "ses_chat" => Some(r"C:\Users\Sam\.kuvo-code\workspace".into()),
                _ => None,
            })
        })
    }
}

#[tokio::test]
async fn defaults_offer_every_agents_models_and_leave_out_retiring_ones() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_model_source(std::sync::Arc::new(Agents));
    let list = LocalSessions::start(engine.clone());
    let accounts = vec![json!({"id":"openai","name":"OpenAI"})];
    kept::keep(
        home.path(),
        &kept::Raw {
            providers: accounts.clone(),
            accounts,
            models: vec![
                json!({"providerID":"openai","id":"gpt-6","name":"GPT-6"}),
                json!({"providerID":"openai","id":"old","name":"Old","status":"deprecated","time":{"released":1}}),
            ],
            fallback: Some(Value::Null),
        },
    );
    let (answer, _) = offer(&engine, &list, "kuvo/models/offered?for=defaults", Demand::Passive, false).await.ok().expect("the defaults are offered");
    let offered = answer["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| (model["providerID"].as_str().unwrap().to_owned(), model["id"].as_str().unwrap().to_owned()))
        .collect::<Vec<_>>();
    assert!(offered.contains(&("openai".into(), "gpt-6".into())), "{offered:?}");
    assert!(offered.contains(&("claude-code".into(), "opus".into())), "{offered:?}");
    assert!(offered.contains(&("codex-cli".into(), "gpt-6".into())), "{offered:?}");
    assert!(!offered.iter().any(|(_, id)| id == "old"), "{offered:?}");
}

#[tokio::test]
async fn a_configured_agent_default_starts_new_sessions_and_bots_on_that_agent_model() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("box")).unwrap();
    kuvo_store::settings::save(home.path(), json!({"model":"claude-code/opus"}).as_object().unwrap()).unwrap();
    std::fs::write(
        home.path().join("box/new-sessions.json"),
        r#"{"agent":"codex-cli"}"#,
    )
    .unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_model_source(std::sync::Arc::new(Agents));
    let list = LocalSessions::start(engine.clone());
    let answer = engine.offered_here(&list, None, false).await.expect("offered without OpenCode");
    assert_eq!(answer["starting"], json!({"providerID":"claude-code","id":"opus"}));
    assert_eq!(
        crate::models::starting_here(&engine, None, "").await,
        Some(Some(json!({"providerID":"claude-code","id":"opus"})))
    );
}

/// The default model is one for every computer of the setup. This one has Claude Code and Codex signed in,
/// and maybe OpenAI through OpenCode: it starts on what it can run, and never on an error.
#[tokio::test]
async fn a_default_this_computer_cant_run_starts_as_if_none_were_chosen() {
    let opus = json!({"providerID":"claude-code","id":"opus"});
    let openai = json!({"providerID":"openai","id":"gpt-6"});
    for (default, agent, opencode, starts) in [
        // The account is another computer's: the same model on the one here.
        ("claude-code@5e9389de/opus", None, false, &opus),
        ("codex-cli@work/gpt-6", None, true, &json!({"providerID":"codex-cli","id":"gpt-6"})),
        // Not here at all, or no longer offered.
        ("cursor/auto", None, false, &opus),
        ("cursor/auto", None, true, &opus),
        ("codex-cli/old", None, false, &opus),
        ("mistral/large", None, false, &opus),
        ("mistral/large", None, true, &opus),
        ("mistral/large", Some("codex-cli"), true, &json!({"providerID":"codex-cli","id":"gpt-6"})),
        ("mistral/large", Some("cursor"), true, &opus),
        ("openai/gpt-6", None, true, &openai),
    ] {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        kuvo_store::settings::save(home.path(), json!({"model":default}).as_object().unwrap()).unwrap();
        kuvo_store::new_sessions::change(home.path(), |kept| *kept = kuvo_store::new_sessions::NewSessions { agent: agent.map(str::to_owned), thinking: Some("high".into()), last: None }).unwrap();
        if opencode {
            let accounts = vec![json!({"id":"openai","name":"OpenAI"})];
            kept::keep(home.path(), &kept::Raw { providers: accounts.clone(), accounts, models: vec![json!({"providerID":"openai","id":"gpt-6","name":"GPT-6"})], fallback: Some(openai.clone()) });
        }
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_model_source(std::sync::Arc::new(Agents));
        let list = LocalSessions::start(engine.clone());
        let case = format!("{default} {agent:?} {opencode}");
        assert_eq!(&engine.offered_here(&list, None, false).await.unwrap()["starting"], starts, "{case}");
        assert_eq!(crate::start_session::starting_model(&engine).await.as_ref(), Some(starts), "{case}");
    }
}

/// Where nobody chose a model for new sessions, one starts on what the person used last here; a
/// choice wins over it, and so does what this computer can run.
#[tokio::test]
async fn a_new_session_starts_on_the_model_used_last_here() {
    let opus = json!({"providerID":"claude-code","id":"opus"});
    let codex = json!({"providerID":"codex-cli","id":"gpt-6"});
    for (default, last, agent, starts) in [
        (None, Some(("codex-cli", "gpt-6")), None, &codex),
        (None, Some(("codex-cli", "gpt-6")), Some("claude-code"), &codex),
        (Some("claude-code/opus"), Some(("codex-cli", "gpt-6")), None, &opus),
        (None, Some(("cursor", "auto")), None, &opus),
        (None, None, Some("codex-cli"), &codex),
        (None, None, None, &opus),
    ] {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        if let Some(default) = default {
            kuvo_store::settings::save(home.path(), json!({"model":default}).as_object().unwrap()).unwrap();
        }
        let last = last.map(|(provider, id)| kuvo_store::new_sessions::Used { provider: provider.into(), id: id.into(), variant: None });
        kuvo_store::new_sessions::change(home.path(), |kept| *kept = kuvo_store::new_sessions::NewSessions { agent: agent.map(str::to_owned), thinking: None, last: last.clone() }).unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_model_source(std::sync::Arc::new(Agents));
        let list = LocalSessions::start(engine.clone());
        let case = format!("{default:?} {last:?} {agent:?}");
        assert_eq!(&engine.offered_here(&list, None, false).await.unwrap()["starting"], starts, "{case}");
        assert_eq!(crate::start_session::starting_model(&engine).await.as_ref(), Some(starts), "{case}");
    }
}

#[tokio::test]
async fn fresh_setup_offers_the_signed_in_agent_in_windows_projects_bots_and_chats() {
    use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Transport};
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_agent_model_source(std::sync::Arc::new(Agents));
    let mut routes = Registry::new();
    let _sessions = engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    for (query, status) in [
        ("", StatusCode::OK),
        ("folder=C%3A%5CUsers%5CSam%5CProject", StatusCode::OK),
        ("session=ses_primary&folder=C%3A%5CUsers%5CSam%5C.kuvo-code%5Cworkspace", StatusCode::OK),
        ("refresh=1&session=ses_chat&folder=C%3A%5CUsers%5CSam%5C.kuvo-code%5Cworkspace", StatusCode::OK),
        ("session=gone&folder=C%3A%5CUsers%5CSam", StatusCode::NOT_FOUND),
        ("folder=C%3A%5CUsers%5C..%5Cother", StatusCode::FORBIDDEN),
        ("model=a%5Cb", StatusCode::FORBIDDEN),
    ] {
        let reply = dispatcher.dispatch(DispatchRequest {
            method: http::Method::GET,
            path: format!("kuvo/models/offered?{query}"),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        }, tokio_util::sync::CancellationToken::new()).await;
        assert_eq!(reply.status, status, "{query}");
        if status == StatusCode::OK {
            let bytes = reply.checked_body("GET", "kuvo/models/offered").await;
            let answer: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(answer["models"].as_array().unwrap().iter().any(|row| row["providerID"] == "claude-code" && row["id"] == "opus"));
            assert_eq!(answer["scoped"] == true, query.contains("session="));
        }
    }
}

#[tokio::test]
async fn fresh_setup_starts_the_picker_and_first_message_on_the_signed_in_agent() {
    for (provider, id) in [("refuseless", "glm"), ("opencode", "flash-free")] {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_model_source(std::sync::Arc::new(Agents));
        let list = LocalSessions::start(engine.clone());
        let other = json!({"providerID":provider, "id":id});
        kept::keep(home.path(), &kept::Raw {
            providers: vec![json!({"id":provider})],
            accounts: vec![json!({"id":provider,"methods":[{"type":"key"}]})],
            models: vec![other.clone()],
            fallback: Some(other.clone()),
        });
        let signed_in = json!({"providerID":"claude-code","id":"opus"});
        let answer = engine.offered_here(&list, None, false).await.unwrap();
        assert_eq!(answer["starting"], signed_in);
        assert_eq!(starting_here_with(&engine, None, "", StartFor::Welcome).await, Some(Some(signed_in.clone())));
        assert_eq!(crate::start_session::starting_model(&engine).await, Some(signed_in));
        assert_eq!(engine.offered_here(&list, Some(&other), false).await.unwrap()["starting"], other);
        kuvo_store::new_sessions::change(home.path(), |kept| *kept = kuvo_store::new_sessions::NewSessions {
            agent: Some("opencode".into()), thinking: None, last: None,
        }).unwrap();
        assert_eq!(crate::start_session::starting_model(&engine).await, Some(other));
    }
}

#[tokio::test]
async fn fresh_setup_does_not_pin_an_engine_fallback_to_chief_before_sign_in() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let fallback = json!({"providerID":"opencode","id":"flash-free"});
    kept::keep(home.path(), &kept::Raw {
        providers: vec![json!({"id":"opencode"})],
        accounts: vec![json!({"id":"opencode"})],
        models: vec![fallback.clone()],
        fallback: Some(fallback.clone()),
    });
    assert_eq!(starting_here_without_asking(&engine, None, "").await, None);
    assert_eq!(starting_here_with(&engine, None, "", StartFor::Welcome).await, None);
    assert_eq!(crate::start_session::starting_model(&engine).await, Some(fallback));
}

/// Codex as the accounts have it, its models not known yet.
struct Codex { signed_in: bool }

impl crate::AgentModelSource for Codex {
    fn catalog(&self, _: bool) -> crate::CatalogRead<'_, crate::AgentCatalog> {
        Box::pin(async {
            Ok(crate::AgentCatalog {
                accounts: vec![crate::ModelAccount {
                    provider: "codex-cli".into(),
                    kind: "codex".into(),
                    id: "default".into(),
                    name: "Codex".into(),
                    short_name: "Codex".into(),
                    label: None,
                    signed_in_as: self.signed_in.then(|| "Codex".into()),
                    plan: None,
                    installed: true,
                    signed_in: self.signed_in,
                    complete: false,
                    removed: false,
                    state: None,
                }],
                models: vec![],
                unavailable: vec![],
                generations: Default::default(),
            })
        })
    }

    fn session_folder<'a>(&'a self, _: &'a str) -> crate::CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
}

/// Chief was there before anyone signed in. His model is one of the person's own plans or keys, also
/// where OpenCode would start on one it gives away.
#[tokio::test]
async fn chief_gets_a_model_of_the_persons_own_plan_and_never_one_given_away() {
    let model = |provider: &str, id: &str, price: f64, released: i64| json!({
        "providerID": provider, "id": id, "name": id, "time": {"released": released},
        "cost": [{"input": price, "output": price}],
    });
    let named = |provider: &str, id: &str| json!({"providerID": provider, "id": id});
    let (free, copilot) = (named("opencode", "flash-free"), named("github-copilot", "gpt-6"));
    for (codex, signed_in, default, starts) in [
        (false, None, &free, None),
        (false, Some("github-copilot"), &free, Some(copilot.clone())),
        (false, Some("github-copilot"), &named("github-copilot", "gpt-5"), Some(named("github-copilot", "gpt-5"))),
        (false, Some("opencode"), &free, Some(named("opencode", "big"))),
        // Codex is signed in to too, and is about to say its models.
        (true, Some("github-copilot"), &free, None),
    ] {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_agent_model_source(std::sync::Arc::new(Codex { signed_in: codex }));
        let account = |id: &str| json!({
            "id": id, "methods": [{"type": "oauth"}],
            "connections": if signed_in == Some(id) { json!([{"type": "credential"}]) } else { json!([]) },
        });
        kept::keep(home.path(), &kept::Raw {
            providers: vec![json!({"id": "opencode"})],
            accounts: vec![account("opencode"), account("github-copilot")],
            models: vec![model("opencode", "flash-free", 0., 3), model("opencode", "big", 1., 2), model("github-copilot", "gpt-5", 0., 1), model("github-copilot", "gpt-6", 0., 2)],
            fallback: Some(default.clone()),
        });
        let case = format!("{codex} {signed_in:?} {default}");
        assert_eq!(starting_here_with(&engine, None, "", StartFor::Welcome).await, starts.map(Some), "{case}");
    }
}
