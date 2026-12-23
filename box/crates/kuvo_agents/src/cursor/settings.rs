//! The settings a Cursor model runs with. A plan can allow only certain full sets of them and
//! refuse a run that leaves one out, so Kuvo always sends one of the sets Cursor's own list has.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const EFFORT_PARAMS: [&str; 3] = ["effort", "reasoning", "reasoning_effort"];

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(super) struct Setting {
    id: String,
    value: String,
}

/// One full set of settings Cursor lets this account run a model with.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub(super) struct Variant {
    params: Vec<Setting>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    default: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    max: bool,
}

impl Variant {
    fn value(&self, id: &str) -> Option<&str> {
        self.params.iter().find(|p| p.id == id).map(|p| p.value.as_str())
    }

    fn differences(&self, other: &Self) -> usize {
        other.params.iter().filter(|p| self.value(&p.id) != Some(p.value.as_str())).count()
    }
}

/// What a model's row in Cursor's list allows.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub(super) struct Allowed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort_param: Option<String>,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default)]
    variants: Vec<Variant>,
}

impl Allowed {
    pub fn read(info: &Value) -> Self {
        let parameters: Vec<(&str, &Value)> = rows(&info["parameters"])
            .filter_map(|p| Some((p["id"].as_str()?, p)))
            .collect();
        let effort = parameters.iter().find(|(id, _)| EFFORT_PARAMS.contains(id));
        let listed: Vec<String> = effort
            .map(|(_, p)| rows(&p["values"]).filter_map(|v| word(&v["value"])).collect())
            .unwrap_or_default();
        let effort_param = effort.map(|(id, _)| (*id).to_owned());
        let mut variants: Vec<Variant> = rows(&info["variants"])
            .map(|variant| Variant {
                params: rows(&variant["params"])
                    .filter_map(|p| Some(Setting { id: p["id"].as_str()?.to_owned(), value: word(&p["value"])? }))
                    .collect(),
                default: variant["isDefault"] == true,
                max: variant["isMaxMode"] == true,
            })
            .collect();
        if variants.is_empty() {
            variants = from_parameters(&parameters, effort_param.as_deref(), &listed);
        }
        let efforts = listed
            .into_iter()
            .filter(|effort| {
                effort_param.as_deref().is_some_and(|id| variants.iter().any(|v| v.value(id) == Some(effort.as_str())))
            })
            .collect();
        Self { effort_param, efforts, variants }
    }

    /// The effort a run gets when none is picked.
    pub fn default_effort(&self) -> Option<String> {
        self.choose(None)?.value(self.effort_param.as_deref()?).map(str::to_owned)
    }

    /// Whether `effort` was picked for this model and the account can't run it.
    pub fn withdrawn(&self, effort: &str) -> bool {
        !effort.is_empty() && !self.efforts.is_empty() && !self.efforts.iter().any(|known| known == effort)
    }

    /// The model as the SDK takes it, with `effort` over Cursor's own defaults, or those alone
    /// where the account can't run it at that effort.
    pub fn selection(&self, model: &str, effort: Option<&str>) -> Value {
        let mut selection = json!({ "id": model });
        if let Some(variant) = effort.and_then(|effort| self.choose(Some(effort))).or_else(|| self.choose(None)) {
            if !variant.params.is_empty() {
                selection["params"] = json!(variant.params);
            }
            if variant.max {
                selection["maxMode"] = json!(true);
            }
        }
        selection
    }

    /// The allowed set nearest to Cursor's default. Cursor's default can be a Max or fast one,
    /// which cost more, so those run only where nothing else does.
    fn choose(&self, effort: Option<&str>) -> Option<&Variant> {
        let usual = self.variants.iter().find(|v| v.default).or(self.variants.first())?;
        self.variants
            .iter()
            .filter(|v| effort.is_none() || self.effort_param.as_deref().and_then(|id| v.value(id)) == effort)
            .min_by_key(|v| (v.max, v.value("fast") == Some("true"), v.differences(usual)))
    }
}

/// A list without variants: each parameter at the value it's known to take, once per effort.
fn from_parameters(parameters: &[(&str, &Value)], effort_param: Option<&str>, efforts: &[String]) -> Vec<Variant> {
    let mut usual = Variant { default: true, ..Variant::default() };
    for (id, parameter) in parameters {
        if let Some(value) = known_value(id, parameter) {
            usual.params.push(Setting { id: (*id).to_owned(), value });
        }
    }
    let mut variants = Vec::new();
    if let Some(id) = effort_param {
        for effort in efforts.iter().filter(|effort| usual.value(id) != Some(effort.as_str())) {
            let mut params: Vec<_> = usual.params.iter().filter(|p| p.id != id).cloned().collect();
            params.push(Setting { id: id.to_owned(), value: effort.clone() });
            variants.push(Variant { params, ..Variant::default() });
        }
    }
    variants.insert(0, usual);
    variants
}

fn known_value(id: &str, parameter: &Value) -> Option<String> {
    let values: Vec<_> = rows(&parameter["values"]).collect();
    if id == "fast" && values.iter().any(|v| word(&v["value"]).as_deref() == Some("false")) {
        return Some("false".into());
    }
    word(&parameter["defaultValue"])
        .or_else(|| word(&values.iter().find(|v| v["default"] == true)?["value"]))
        .or_else(|| match values.as_slice() {
            [only] => word(&only["value"]),
            _ => None,
        })
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn word(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pairs: &[(&str, &str)]) -> Value {
        pairs.iter().map(|(id, value)| json!({ "id": id, "value": value })).collect()
    }

    fn variant(pairs: &[(&str, &str)], flag: &str) -> Value {
        json!({ "params": params(pairs), "displayName": "One", flag: true })
    }

    #[test]
    fn the_cheaper_set_runs_unless_the_effort_needs_another() {
        let model = Allowed::read(&json!({
            "parameters": [
                { "id": "context", "values": [{ "value": "200k" }, { "value": "1m" }] },
                { "id": "effort", "values": [{ "value": "low" }, { "value": "high" }, { "value": "max" }, { "value": "gone" }] },
                { "id": "fast", "values": [{ "value": "true" }, { "value": "false" }] },
            ],
            "variants": [
                { "params": params(&[("context", "1m"), ("effort", "high"), ("fast", "true")]), "isDefault": true, "isMaxMode": true },
                variant(&[("context", "200k"), ("effort", "low"), ("fast", "false")], "x"),
                variant(&[("context", "200k"), ("effort", "high"), ("fast", "true")], "x"),
                variant(&[("context", "200k"), ("effort", "high"), ("fast", "false")], "x"),
                variant(&[("context", "1m"), ("effort", "max"), ("fast", "false")], "isMaxMode"),
            ],
        }));
        assert_eq!(model.efforts, ["low", "high", "max"], "only what the plan runs");
        assert_eq!(model.default_effort().as_deref(), Some("high"));
        let high = json!({ "id": "m", "params": params(&[("context", "200k"), ("effort", "high"), ("fast", "false")]) });
        assert_eq!(model.selection("m", None), high);
        assert_eq!(model.selection("m", Some("high")), high);
        assert_eq!(
            model.selection("m", Some("max")),
            json!({ "id": "m", "params": params(&[("context", "1m"), ("effort", "max"), ("fast", "false")]), "maxMode": true })
        );
        assert_eq!(model.selection("m", Some("gone")), high, "an effort the plan lost runs at the default");
        assert!(model.withdrawn("gone") && !model.withdrawn("max"));
    }

    #[test]
    fn a_list_without_variants_still_gives_every_setting_it_knows() {
        let model = Allowed::read(&json!({ "parameters": [
            { "id": "effort", "values": [{ "value": "low" }, { "value": "high" }] },
            { "id": "context", "values": [{ "value": "256k" }] },
            { "id": "fast", "values": [{ "value": "true" }, { "value": "false" }] },
        ] }));
        assert_eq!(model.default_effort(), None, "Grok Build didn't say which it uses");
        assert_eq!(model.selection("m", None)["params"], params(&[("context", "256k"), ("fast", "false")]));
        assert_eq!(
            model.selection("m", Some("low"))["params"],
            params(&[("context", "256k"), ("fast", "false"), ("effort", "low")])
        );
        let plain = Allowed::read(&json!({ "id": "auto" }));
        assert_eq!(plain.selection("auto", Some("high")), json!({ "id": "auto" }));
        assert!(!plain.withdrawn("high"), "a model without efforts has none to lose");
    }
}
