//! Only offer a form when every field and constraint can be checked here.
//! The agent's older, display-only fields lose the distinction between text and numbers.
use super::{Form, Refusal, invalid};
use kuvo_protocol::elicitation::{Choice, Input, Kind, sign_in_address};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Serialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub(super) enum Elicitation {
    Form { fields: Vec<Input> },
    Url { url: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Schema {
    #[serde(rename = "type")]
    kind: String,
    properties: Map<String, Value>,
    #[serde(default)]
    required: Vec<String>,
    #[serde(rename = "$schema")]
    _schema: Option<String>,
    #[serde(rename = "additionalProperties")]
    _additional: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawInput {
    #[serde(rename = "type")]
    kind: Kind,
    title: Option<String>,
    description: Option<String>,
    format: Option<String>,
    default: Option<Value>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    #[serde(rename = "enum")]
    values: Option<Vec<String>>,
    enum_names: Option<Vec<String>>,
    #[serde(alias = "anyOf")]
    one_of: Option<Vec<RawChoice>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChoice {
    #[serde(rename = "const")]
    value: String,
    title: String,
    description: Option<String>,
}

impl RawInput {
    fn parse(key: String, raw: Value, required: bool) -> Option<Input> {
        let mut field: Self = serde_json::from_value(raw).ok()?;
        if field.kind == Kind::Enum {
            return None;
        }
        let mut options = Vec::new();
        if let Some(values) = field.values.take() {
            if field.one_of.is_some()
                || field
                    .enum_names
                    .as_ref()
                    .is_some_and(|names| names.len() != values.len())
            {
                return None;
            }
            let labels = field.enum_names.take().unwrap_or_else(|| values.clone());
            field.one_of = Some(
                values
                    .into_iter()
                    .zip(labels)
                    .map(|(value, label)| RawChoice {
                        value,
                        title: label,
                        description: None,
                    })
                    .collect(),
            );
        }
        if let Some(choices) = field.one_of.take() {
            if choices.is_empty() || field.kind != Kind::String {
                return None;
            }
            field.kind = Kind::Enum;
            options = choices
                .into_iter()
                .map(|choice| Choice {
                    value: choice.value,
                    label: choice.title,
                    description: choice.description,
                })
                .collect();
        }
        if field.enum_names.is_some()
            || field
                .format
                .as_deref()
                .is_some_and(|format| format != "password" || field.kind != Kind::String)
            || (field.min_length.is_some() || field.max_length.is_some())
                && field.kind != Kind::String
            || (field.minimum.is_some() || field.maximum.is_some())
                && !matches!(field.kind, Kind::Number | Kind::Integer)
            || field
                .min_length
                .zip(field.max_length)
                .is_some_and(|(min, max)| min > max)
            || field
                .minimum
                .zip(field.maximum)
                .is_some_and(|(min, max)| min > max)
        {
            return None;
        }
        let input = Input {
            key,
            required,
            kind: field.kind,
            title: field.title,
            description: field.description,
            format: field.format,
            default: field.default,
            min_length: field.min_length,
            max_length: field.max_length,
            minimum: field.minimum,
            maximum: field.maximum,
            options,
        };
        if input
            .default
            .as_ref()
            .is_some_and(|value| !input.valid(value))
        {
            return None;
        }
        Some(input)
    }
}

impl Elicitation {
    pub(super) fn card(form: &Form, title: &str) -> Option<(Value, Self)> {
        let meta = &form.metadata;
        if meta["kind"] != "mcp-elicitation"
            || form.fields.iter().any(|f| f.hidden || !f.when.is_empty())
        {
            return None;
        }
        let request = match meta["mode"].as_str()? {
            "url" => Self::Url {
                url: sign_in_address(meta["url"].as_str()?)?,
            },
            "form" => {
                let schema: Schema =
                    serde_json::from_value(meta["requestedSchema"].clone()).ok()?;
                if schema.kind != "object"
                    || schema
                        .required
                        .iter()
                        .any(|key| !schema.properties.contains_key(key))
                {
                    return None;
                }
                let fields = schema
                    .properties
                    .into_iter()
                    .map(|(key, raw)| {
                        let required = schema.required.contains(&key);
                        RawInput::parse(key, raw, required)
                    })
                    .collect::<Option<_>>()?;
                Self::Form { fields }
            }
            _ => return None,
        };
        let mut card = json!(request);
        card["kind"] = json!("elicitation");
        card["server"] = json!(meta["server"].as_str()?);
        card["title"] = json!(title);
        card["message"] = json!(form.describe());
        card["dismiss"] = json!(true);
        Some((card, request))
    }

    pub(super) fn accept(&self, given: &Value) -> Result<Map<String, Value>, Refusal> {
        let Self::Form { fields } = self else {
            if given.get("answers").is_some() {
                return Err(invalid("This link takes no fields."));
            }
            return Ok(Map::new());
        };
        let values = given["answers"]
            .as_object()
            .ok_or_else(|| invalid("Send the form answers by field name."))?;
        if values
            .keys()
            .any(|key| !fields.iter().any(|field| field.key == *key))
        {
            return Err(invalid("Only send fields in this form."));
        }
        for field in fields {
            let label = field.title.as_ref().unwrap_or(&field.key);
            match values.get(&field.key) {
                None if !field.required => {}
                None => return Err(invalid(format!("{label} is required."))),
                Some(value) if !field.valid(value) => {
                    return Err(invalid(format!("Check {label}.")));
                }
                _ => {}
            }
        }
        Ok(values.clone())
    }
}
