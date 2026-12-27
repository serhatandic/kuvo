//! Tests for the generated route table and the names of its types.
use serde::Deserialize;
use std::collections::BTreeMap;
#[path = "../generate/mod.rs"]
mod generate;
#[allow(dead_code)]
#[path = "../src/shape.rs"]
mod shape;
use shape::Shape;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answers {
    error: Shape,
    passed_on: Vec<String>,
    routes: Vec<Route>,
}
#[derive(Deserialize)]
struct Route {
    route: String,
    feature: String,
    answers: BTreeMap<u16, Shape>,
    body: Option<Shape>,
}

fn example_routes(answers: Answers) -> String {
    let mut docs = serde_json::json!({});
    for route in &answers.routes {
        docs[&route.route] = serde_json::json!({"relayBytes": 1024});
    }
    generate::routes(answers, &docs).unwrap()
}

#[test]
fn each_route_needs_a_relay_size_or_an_explicit_file() {
    let answers = || {
        serde_json::from_value(serde_json::json!({
            "error": "any", "passedOn": [], "routes": [{
                "route": "GET kuvo/example", "feature": "example", "answers": {"200": "any"}
            }]
        })).unwrap()
    };
    let mut docs = serde_json::json!({"GET kuvo/example": {}});
    let error = generate::routes(answers(), &docs).unwrap_err();
    assert!(error.contains("GET kuvo/example") && error.contains("relayBytes"));

    docs["GET kuvo/example"]["relayBytes"] = 1234.into();
    let generated = generate::routes(answers(), &docs).unwrap();
    assert!(generated.contains("relay: crate::RelaySize::Bytes(1234)"));

    docs["GET kuvo/example"]["relayBytes"] = "file".into();
    let generated = generate::routes(answers(), &docs).unwrap();
    assert!(generated.contains("relay: crate::RelaySize::File"));
}

#[test]
fn a_route_declares_which_of_its_values_name_a_folder() {
    let answers = || serde_json::from_value(serde_json::json!({
        "error": "any", "passedOn": [], "routes": [{
            "route": "GET kuvo/example", "feature": "example", "answers": {"200": "any"}
        }]
    })).unwrap();
    let mut docs = serde_json::json!({"GET kuvo/example": {"relayBytes": 1}});
    assert!(generate::routes(answers(), &docs).unwrap().contains("paths: &[]"));
    docs["GET kuvo/example"]["paths"] = serde_json::json!({"folder": "place", "project": "projectKey"});
    let generated = generate::routes(answers(), &docs).unwrap();
    assert!(generated.contains(r#"("folder", crate::PathValue::Place), ("project", crate::PathValue::ProjectKey), "#));
    for wrong in [serde_json::json!(["folder"]), serde_json::json!({"folder": "text"})] {
        docs["GET kuvo/example"]["paths"] = wrong;
        assert!(generate::routes(answers(), &docs).unwrap_err().contains("GET kuvo/example"));
    }
}

#[test]
fn enum_name_is_its_field_path_not_the_number_of_words() {
    for choices in [vec!["waiting", "ready"], vec!["waiting", "ready", "failed"]] {
        let schema = serde_json::json!({
            "error": "any", "passedOn": [], "routes": [{
                "route": "GET kuvo/example", "feature": "example",
                "answers": {"200": {"object": {"state": {"oneOf": choices.into_iter().map(|word| serde_json::json!({"literal": word})).collect::<Vec<_>>()}}}}
            }]
        });
        let generated = example_routes(serde_json::from_value(schema).unwrap());
        assert!(generated.contains("pub enum GetKuvoExampleStatus200State {"));
        assert!(!generated.contains("pub enum GetKuvoExampleStatus200State2 {"));
        assert!(!generated.contains("pub enum GetKuvoExampleStatus200State3 {"));
    }
}

#[test]
fn a_shared_type_keeps_both_route_paths_when_one_route_changes() {
    for changed in [false, true] {
        let first = if changed { vec!["waiting", "ready", "failed"] } else { vec!["waiting", "ready"] };
        let make_route = |route: &str, choices: Vec<&str>| serde_json::json!({
            "route": route, "feature": "example", "answers": {"200": {"object": {
                "state": {"oneOf": choices.into_iter().map(|word| serde_json::json!({"literal": word})).collect::<Vec<_>>()}
            }}}
        });
        let schema = serde_json::json!({
            "error": "any", "passedOn": [], "routes": [
                make_route("GET kuvo/first", first),
                make_route("GET kuvo/second", vec!["waiting", "ready"])
            ]
        });
        let generated = example_routes(serde_json::from_value(schema).unwrap());
        assert!(generated.contains("pub enum GetKuvoFirstStatus200State {"));
        assert!(generated.contains("pub enum GetKuvoSecondStatus200State {")
            || generated.contains("pub type GetKuvoSecondStatus200State = GetKuvoFirstStatus200State;"));
    }
}

#[test]
fn named_untagged_alternatives_do_not_renumber_when_one_is_inserted() {
    for insert in [false, true] {
        let mut choices = vec![
            serde_json::json!({"label":"Files", "shape":{"object":{"files":{"list":{"oneOf":[{"literal":"added"},{"literal":"changed"}]}}}}}),
            serde_json::json!({"label":"Count", "shape":{"object":{"count":"number"}}}),
        ];
        if insert { choices.insert(0, serde_json::json!({"label":"Pending","shape":{"object":{"pending":"bool"}}})); }
        let schema = serde_json::json!({"error":"any", "passedOn":[], "routes":[
            {"route":"GET kuvo/example", "feature":"example", "answers":{"200":{"oneOf":choices}}}
        ]});
        let answers: Answers = serde_json::from_value(schema).unwrap();
        // Labels never appear in the public shape vectors.
        assert!(!serde_json::to_string(&answers.routes[0].answers[&200]).unwrap().contains("label"));
        let generated = example_routes(answers);
        assert!(generated.contains("pub enum GetKuvoExampleStatus200FilesFilesItem {"));
        assert!(generated.contains("Files(crate::routes::types::GetKuvoExampleStatus200Files)"));
        assert!(generated.contains("Count(crate::routes::types::GetKuvoExampleStatus200Count)"));
    }
}
