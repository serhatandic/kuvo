//! What the bot routes ask the engine: the models that run here, what a bot's
//! conversation is told, and telling it.

use kuvo_engine::BotEngine;
use serde_json::{Value, json};

/// A model that runs here: its provider and id, its name and efforts, and other ids it's known by.
#[derive(Clone, Debug, PartialEq)]
pub struct Usable {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
    pub aliases: Vec<String>,
    pub retiring: bool,
}

impl Usable {
    /// A row of the models offered.
    pub fn of(row: &Value) -> Option<Self> {
        let strings = |value: &Value| -> Vec<String> {
            let list = value.as_array().into_iter().flatten();
            list.filter_map(Value::as_str).map(str::to_owned).collect()
        };
        let id = row.get("id")?.as_str()?;
        let name = row["name"].as_str().filter(|name| !name.is_empty());
        Some(Self {
            provider: row.get("providerID")?.as_str()?.to_owned(),
            id: id.to_owned(),
            name: name.unwrap_or(id).to_owned(),
            efforts: strings(&row["efforts"]),
            aliases: strings(&row["aliases"]),
            retiring: row["retiring"] == true,
        })
    }
}

/// The models that run here, with their efforts.
pub async fn usable_models(engine: &BotEngine) -> Vec<Usable> {
    engine.models().await.iter().filter_map(Usable::of).collect()
}

/// The same, to look `wanted` up.
pub async fn usable_models_with(engine: &BotEngine, wanted: &Value) -> Vec<Usable> {
    engine.models_with(wanted).await.iter().filter_map(Usable::of).collect()
}

/// The model named `model` among `models`: by its own id, else one it's an alias of.
pub fn model_named<'a>(model: &Value, models: &'a [Usable]) -> Option<&'a Usable> {
    let provider = model["providerID"].as_str()?;
    let id = model["id"].as_str()?;
    let of_provider: Vec<_> = models
        .iter()
        .filter(|each| each.provider == provider)
        .collect();
    of_provider
        .iter()
        .find(|each| each.id == id)
        .or_else(|| {
            of_provider
                .iter()
                .find(|each| each.aliases.iter().any(|alias| alias == id))
        })
        .copied()
}

/// The model a new bot starts on here, with none named: by the box's rule, else (while that
/// can't say) the first that runs; none for none.
pub async fn starting_model(engine: &BotEngine) -> Option<Value> {
    if let Some(model) = engine.starting_model("").await {
        return model;
    }
    let models = usable_models(engine).await;
    let first = models.iter().find(|model| !model.retiring)?;
    Some(json!({"id": first.id, "providerID": first.provider}))
}

/// What a conversation is told as a bot (its `kuvo.bot` entry): its words, `Some(None)` for none,
/// `None` where that can't be read.
pub(crate) async fn told_there(engine: &BotEngine, session: &str) -> Option<Option<String>> {
    engine.agent_told(session, "kuvo.bot").await
}

/// The conversation told `text` as a bot; whether it got there.
pub async fn tell(engine: &BotEngine, session: &str, text: &str) -> bool {
    engine.agent_tell(session, "kuvo.bot", text).await == Some(true)
}
