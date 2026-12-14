//! The normalized fields a conversation can offer. The owner checks the same
//! types and limits as the card, even when the client skipped its checks.
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    pub minimum: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maximum: Option<f64>,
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
            Kind::Integer | Kind::Number => value.as_f64().is_some_and(|number| {
                (self.kind == Kind::Number || value.is_i64() || value.is_u64())
                    && self.minimum.is_none_or(|min| number >= min)
                    && self.maximum.is_none_or(|max| number <= max)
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
        let limit = match (self.minimum, self.maximum) {
            (Some(min), Some(max)) => format!(" between {min} and {max}"),
            (Some(1.0), None) if self.kind == Kind::Integer => " greater than zero".into(),
            (Some(min), None) => format!(" of {min} or more"),
            (None, Some(max)) => format!(" of {max} or less"),
            _ => String::new(),
        };
        Err(format!("Enter {what}{limit}."))
    }
}
