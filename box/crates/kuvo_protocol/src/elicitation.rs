//! The normalized fields a conversation can offer. The owner checks the same
//! types and limits as the card, even when the client skipped its checks.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

pub fn sign_in_address(address: &str) -> Option<String> {
    let url = url::Url::parse(address).ok()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none())
        .then(|| url.into())
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    pub key: String,
    pub required: bool,
    #[serde(rename = "type")]
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_length: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_length: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<Number>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    String,
    Integer,
    Number,
    Boolean,
    Enum,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub value: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

// Preserve integer precision across the full JSON i64/u64 range. A float
// with a fractional part is small enough for an exact integer comparison.
fn compare(a: &Number, b: &Number) -> std::cmp::Ordering {
    fn integer(n: &Number) -> Option<i128> {
        n.as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
    }
    fn against_float(i: i128, f: f64) -> std::cmp::Ordering {
        i.cmp(&(f as i128))
            .then_with(|| 0.0_f64.partial_cmp(&f.fract()).unwrap())
    }
    match (integer(a), integer(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(x), None) => against_float(x, b.as_f64().unwrap()),
        (None, Some(y)) => against_float(y, a.as_f64().unwrap()).reverse(),
        (None, None) => a.as_f64().partial_cmp(&b.as_f64()).unwrap(),
    }
}

impl Input {
    pub fn valid(&self, value: &Value) -> bool {
        match self.kind {
            Kind::Boolean => value.is_boolean(),
            Kind::Enum => self.options.iter().any(|option| value == &option.value),
            Kind::String => value.as_str().is_some_and(|text| {
                let len = text.chars().count();
                self.min_length.is_none_or(|min| len >= min)
                    && self.max_length.is_none_or(|max| len <= max)
            }),
            Kind::Integer | Kind::Number => value.as_number().is_some_and(|number| {
                (self.kind == Kind::Number || value.is_i64() || value.is_u64())
                    && self
                        .minimum
                        .as_ref()
                        .is_none_or(|min| !compare(number, min).is_lt())
                    && self
                        .maximum
                        .as_ref()
                        .is_none_or(|max| !compare(number, max).is_gt())
            }),
        }
    }

    /// An empty editor leaves an optional field out. Preserve the exact words
    /// of a text field, including spaces in a password.
    pub fn entered(&self, text: &str) -> Result<Option<Value>, String> {
        if text.is_empty() {
            return if self.required {
                Err("Enter a value.".into())
            } else {
                Ok(None)
            };
        }
        if self.kind == Kind::String {
            let value = Value::String(text.into());
            if self.valid(&value) {
                return Ok(Some(value));
            }
            let len = text.chars().count();
            if let Some(min) = self.min_length.filter(|min| len < *min) {
                return Err(format!("Enter at least {min} characters."));
            }
            return Err(format!(
                "Enter at most {} characters.",
                self.max_length.unwrap_or_default()
            ));
        }
        let number = if self.kind == Kind::Integer {
            text.trim()
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| text.trim().parse::<u64>().map(Value::from))
                .ok()
        } else {
            text.trim()
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
        };
        if let Some(value) = number.filter(|value| self.valid(value)) {
            return Ok(Some(value));
        }
        let what = if self.kind == Kind::Integer {
            "a whole number"
        } else {
            "a number"
        };
        let limit = match (&self.minimum, &self.maximum) {
            (Some(min), Some(max)) => format!(" between {min} and {max}"),
            (Some(min), None) if min.as_f64() == Some(1.) && self.kind == Kind::Integer => {
                " greater than zero".into()
            }
            (Some(min), None) => format!(" of {min} or more"),
            (None, Some(max)) => format!(" of {max} or less"),
            _ => String::new(),
        };
        Err(format!("Enter {what}{limit}."))
    }
}

#[derive(Serialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum Elicitation {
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
    minimum: Option<Number>,
    maximum: Option<Number>,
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
        // Option<T> alone would silently drop an explicit null constraint.
        if raw.as_object()?.values().any(Value::is_null) {
            return None;
        }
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
            let mut seen = std::collections::HashSet::new();
            if choices.iter().any(|choice| !seen.insert(&choice.value)) {
                return None;
            }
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
                .as_ref()
                .zip(field.maximum.as_ref())
                .is_some_and(|(min, max)| compare(min, max).is_gt())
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
    /// The original schema is authoritative, including on the older form route.
    pub fn from_metadata(meta: &Map<String, Value>) -> Option<Self> {
        if meta.get("kind")? != "mcp-elicitation" {
            return None;
        }
        let request = match meta.get("mode")?.as_str()? {
            "url" => Self::Url {
                url: sign_in_address(meta.get("url")?.as_str()?)?,
            },
            "form" => {
                let schema: Schema =
                    serde_json::from_value(meta.get("requestedSchema")?.clone()).ok()?;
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
        Some(request)
    }

    /// The old form represents numeric and boolean editors as strings.
    /// Convert only those representations, then check the same live fields.
    pub fn validate_native(&self, values: &mut Map<String, Value>) -> Result<(), String> {
        let Self::Form { fields } = self else {
            return if values.is_empty() {
                Ok(())
            } else {
                Err("This link takes no fields.".into())
            };
        };
        for field in fields {
            let Some(value) = values.get_mut(&field.key) else {
                continue;
            };
            let Some(text) = value.as_str() else { continue };
            match field.kind {
                Kind::Number | Kind::Integer => {
                    *value = field.entered(text)?.ok_or("Enter a number.")?;
                }
                Kind::Boolean if matches!(text, "true" | "false") => {
                    *value = Value::Bool(text == "true")
                }
                _ => {}
            }
        }
        Self::validate(fields, values)
    }

    pub fn accept(&self, given: &Value) -> Result<Map<String, Value>, String> {
        let Self::Form { fields } = self else {
            if given.get("answers").is_some() {
                return Err("This link takes no fields.".into());
            }
            return Ok(Map::new());
        };
        let values = given["answers"]
            .as_object()
            .ok_or("Send the form answers by field name.")?;
        Self::validate(fields, values)?;
        Ok(values.clone())
    }

    fn validate(fields: &[Input], values: &Map<String, Value>) -> Result<(), String> {
        if values
            .keys()
            .any(|key| !fields.iter().any(|field| field.key == *key))
        {
            return Err("Only send fields in this form.".into());
        }
        for field in fields {
            let label = field.title.as_ref().unwrap_or(&field.key);
            match values.get(&field.key) {
                None if !field.required => {}
                None => return Err(format!("{label} is required.")),
                Some(value) if !field.valid(value) => {
                    return Err(format!("Check {label}."));
                }
                _ => {}
            }
        }
        Ok(())
    }
}
