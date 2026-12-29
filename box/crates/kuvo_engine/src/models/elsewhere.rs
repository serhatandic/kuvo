//! Names for the picker from the model catalogs the setup already keeps.
//! A remote offer supplies a name, never permission to run here.
use super::{Engine, ModelRef};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Default)]
pub struct OtherModels {
    pub nobody: bool,
    /// Newest computer first. A model is included only if its account is in use there.
    pub computers: Vec<Vec<Value>>,
}

pub(crate) type Offers = Arc<dyn Fn() -> OtherModels + Send + Sync>;

impl Engine {
    pub fn with_other_models(
        mut self,
        read: impl Fn() -> OtherModels + Send + Sync + 'static,
    ) -> Self {
        self.other_models = Some(Arc::new(read));
        self
    }

    /// A name on a new computer, before the local agent has ever listed
    /// providers. Only a provider confirmed on a peer can be named here.
    pub(super) fn provider_elsewhere(&self, model: &ModelRef) -> Option<String> {
        let other = self.other_models.as_ref()?();
        other.computers.into_iter().flatten().find_map(|row| {
            if row["side"] != "engine"
                || row["free"] == true
                || row["providerID"] != model.provider
                || row["id"] != model.id
            {
                return None;
            }
            row["providerName"].as_str().map(str::to_owned)
        })
    }

    /// The model's own name as another computer lists it, for one never listed here.
    pub(super) fn name_elsewhere(&self, model: &ModelRef) -> Option<String> {
        let other = self.other_models.as_ref()?();
        other.computers.into_iter().flatten().find_map(|row| {
            (row["providerID"] == model.provider && row["id"] == model.id)
                .then(|| row["name"].as_str().map(str::to_owned))?
        })
    }

    pub(super) async fn offer_sign_ins(
        &self,
        answer: &mut Value,
        preferred: &[Option<ModelRef>],
        known: Option<&str>,
    ) {
        let Some(read) = &self.other_models else {
            return;
        };
        let other = read();
        if other.nobody {
            answer["nobody"] = true.into();
        }
        let local = answer["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|model| model["free"] != true)
            .filter_map(|model| model["providerID"].as_str())
            .collect::<BTreeSet<_>>();
        let mut by_id = BTreeMap::<String, (usize, usize, Vec<Value>)>::new();
        for (index, computer) in other.computers.into_iter().enumerate() {
            let mut seen = BTreeSet::new();
            for row in computer {
                let Some(id) = row["providerID"].as_str() else {
                    continue;
                };
                if local.contains(id) {
                    continue;
                }
                // Choose the newest list before filtering. Even a list with no choices
                // supersedes older copies that may still offer those models.
                let (uses, newest, names) = by_id
                    .entry(id.to_owned())
                    .or_insert_with(|| (0, index, vec![]));
                if row["free"] == true || row["retiring"] == true || row["hidden"] == true {
                    continue;
                }
                *uses += usize::from(seen.insert(id.to_owned()));
                if *newest == index {
                    // Only picker fields belong on the client response.
                    names.push(json!({"providerID":id, "id":row["id"], "name":row["name"],
                        "side":row["side"], "aliases":row["aliases"], "efforts":row["efforts"]}));
                }
            }
        }
        let mut ordered: Vec<_> = by_id.into_values().filter(|(_, _, names)| !names.is_empty()).collect();
        ordered.sort_by_key(|(count, newest, _)| (std::cmp::Reverse(*count), *newest));
        let mut choices = Vec::new();
        for (_, _, names) in ordered {
            let Some(need) = self.model_needs(&names[0]).await else {
                continue;
            };
            choices.push(json!({"needs":need, "models":names}));
        }
        if answer["starting"].is_null() {
            if let Some(start) = first(&choices, preferred) {
                answer["startsOn"] = start;
            }
        }
        // Only the requested choices are conditional. Local models and the
        // starting selection may have changed independently.
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(serde_json::to_vec(&choices).expect("JSON values"));
        let revision = hex::encode(&digest[..16]);
        if known == Some(&revision) {
            answer["signInsUnchanged"] = true.into();
        } else {
            answer["toSignIn"] = Value::Array(choices);
        }
        answer["signInsRevision"] = revision.into();
    }
}

fn first(choices: &[Value], preferred: &[Option<ModelRef>]) -> Option<Value> {
    for model in preferred.iter().flatten() {
        if let Some(row) = choices.iter().find(|row| {
            row["needs"]["account"]["id"] == model.provider
                && row["models"]
                    .as_array()
                    .is_some_and(|names| names.iter().any(|name| name["id"] == model.id))
        }) {
            return Some(json!({"model":model, "needs":row["needs"]}));
        }
    }
    let first = choices.first()?;
    let model = &first["models"][0];
    Some(
        json!({"model":{"providerID":model["providerID"], "id":model["id"]}, "needs":first["needs"]}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentCatalog, AgentModelSource, CatalogRead, signed::*};

    struct SignedOut;
    impl AgentModelSource for SignedOut {
        fn session_folder<'a>(&'a self, _: &'a str) -> CatalogRead<'a, Option<String>> {
            Box::pin(async { Ok(None) })
        }
        fn catalog(&self, _: bool) -> CatalogRead<'_, AgentCatalog> {
            Box::pin(async { unreachable!("The picker already has its catalog") })
        }
        fn sign_in<'a>(&'a self, id: &'a str, _refresh: bool) -> CatalogRead<'a, Option<Reading>> {
            Box::pin(async move {
                let account = Account {
                    id: id.into(),
                    name: "Example".into(),
                    short_name: "Example".into(),
                    label: None,
                };
                Ok(Some(Reading::Missing(Need {
                    account,
                    side: Side::Agents,
                    first: First::SignIn,
                    why: Why::Never,
                })))
            })
        }
    }

    #[tokio::test]
    async fn an_older_list_cannot_offer_a_providers_last_hidden_or_retiring_models() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_agent_model_source(Arc::new(SignedOut))
            .with_other_models(|| {
                let row = |id: &str| json!({"providerID":"codex-cli","id":id,"name":id,
                    "side":"agents","aliases":[],"efforts":[]});
                let older = vec![row("archive"), row("early")];
                let mut latest = older.clone();
                latest[0]["hidden"] = true.into();
                latest[1]["retiring"] = true.into();
                OtherModels { nobody:false, computers:vec![latest, older] }
            });
        for id in ["archive", "early"] {
            let model = ModelRef { provider: "codex-cli".into(), id: id.into(), variant: None };
            assert_eq!(engine.name_elsewhere(&model).as_deref(), Some(id));
            let mut reply = json!({"models":[],"starting":null});
            engine.offer_sign_ins(&mut reply, &[Some(model)], None).await;
            assert!(reply.get("startsOn").is_none(), "{reply}");
            assert_eq!(reply["toSignIn"], json!([]));
        }
    }

    #[tokio::test]
    async fn only_the_newest_names_are_sent_once_for_a_full_catalog() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap()
            .with_agent_model_source(Arc::new(SignedOut))
            .with_other_models(|| {
                let names = |prefix:&str| (0..2000).map(|n| json!({
                    "providerID":"codex-cli", "id":format!("model-{n:04}"), "name":format!("{prefix} {n:04}"),
                    "side":"agents", "aliases":[], "efforts":["low","high"]
                })).collect();
                OtherModels { nobody:false, computers:vec![names("Model"), names("Older")] }
            });
        let mut reply = json!({"models":[],"known":{"engine":true,"agents":true},"starting":null});
        let mut again = reply.clone();
        engine.offer_sign_ins(&mut reply, &[], None).await;
        let answer: kuvo_protocol::routes::get_kuvo_models_offered::Status200 =
            serde_json::from_value(reply).unwrap();
        let actual = serde_json::to_value(answer).unwrap();
        let choices = &actual["toSignIn"];
        assert_eq!(choices[0]["models"].as_array().unwrap().len(), 2000);
        assert_eq!(choices[0]["models"][0]["name"], "Model 0000");
        assert_eq!(actual["startsOn"]["model"]["id"], "model-0000");
        let bytes = serde_json::to_vec(choices).unwrap().len();
        assert_eq!(bytes, 238194);
        let revision = actual["signInsRevision"].as_str().unwrap();
        engine.offer_sign_ins(&mut again, &[], Some(revision)).await;
        let same: kuvo_protocol::routes::get_kuvo_models_offered::Status200 =
            serde_json::from_value(again).unwrap();
        let repeated = serde_json::to_value(same).unwrap();
        assert!(repeated.get("toSignIn").is_none());
        assert_eq!(repeated["signInsRevision"], revision);
        assert_eq!(repeated["signInsUnchanged"], true);
        // Whole encoded route bodies, including the unchanged local part.
        assert_eq!(serde_json::to_vec(&actual).unwrap().len(), 238572);
        assert_eq!(serde_json::to_vec(&repeated).unwrap().len(), 390);
    }
}
