//! Only offer a form when every field and constraint can be checked here.
//! The agent's older, display-only fields lose the distinction between text and numbers.
use super::{Form, Refusal, invalid};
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Input {
    #[serde(skip_deserializing)]
    key: String,
    #[serde(skip_deserializing)]
    required: bool,
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_length: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_length: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    minimum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maximum: Option<f64>,
    #[serde(rename = "enum", skip_serializing)]
    values: Option<Vec<String>>,
    #[serde(skip_serializing)]
    enum_names: Option<Vec<String>>,
    #[serde(skip_serializing, alias = "anyOf")]
    one_of: Option<Vec<Choice>>,
    #[serde(skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    options: Vec<Choice>,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    String,
    Integer,
    Number,
    Boolean,
    #[serde(skip_deserializing)]
    Enum,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    #[serde(rename(deserialize = "const"))]
    value: String,
    #[serde(rename(deserialize = "title"))]
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

impl Input {
    fn parse(key: String, raw: Value, required: bool) -> Option<Self> {
        let mut field: Self = serde_json::from_value(raw).ok()?;
        field.key = key;
        field.required = required;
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
                    .map(|(value, label)| Choice {
                        value,
                        label,
                        description: None,
                    })
                    .collect(),
            );
        }
        if let Some(options) = field.one_of.take() {
            if options.is_empty() || field.kind != Kind::String {
                return None;
            }
            field.kind = Kind::Enum;
            field.options = options;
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
            || field
                .default
                .as_ref()
                .is_some_and(|value| !field.valid(value))
        {
            return None;
        }
        Some(field)
    }

    fn valid(&self, value: &Value) -> bool {
        match self.kind {
            Kind::Boolean => value.is_boolean(),
            Kind::Enum => self.options.iter().any(|option| value == &option.value),
            Kind::String => value.as_str().is_some_and(|text| {
                let len = text.chars().count();
                self.min_length.is_none_or(|min| len >= min)
                    && self.max_length.is_none_or(|max| len <= max)
            }),
            Kind::Integer | Kind::Number => value.as_f64().is_some_and(|number| {
                (self.kind == Kind::Number || value.is_i64() || value.is_u64())
                    && self.minimum.is_none_or(|min| number >= min)
                    && self.maximum.is_none_or(|max| number <= max)
            }),
        }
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
            "url" => {
                let url = url::Url::parse(meta["url"].as_str()?).ok()?;
                if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some()
                {
                    return None;
                }
                Self::Url { url: url.into() }
            }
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
                        Input::parse(key, raw, required)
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
