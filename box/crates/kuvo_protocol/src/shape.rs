//! The route shape language, shared by the build generator and the JSON checker.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum Shape {
    Primitive(Primitive),
    Compound(Compound),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Primitive {
    String,
    Number,
    Bool,
    Null,
    Any,
    Bytes,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Compound {
    Literal(Literal),
    List(Child),
    Map(Child),
    Object(Fields),
    OneOf(Cow<'static, [Child]>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Child {
    Static(&'static Shape),
    Owned(Box<Shape>),
    // Source-only label for an otherwise ambiguous union alternative.
    Named { label: String, shape: Box<Shape> },
}

impl Child {
    pub fn shape(&self) -> &Shape {
        match self {
            Self::Static(shape) => shape,
            Self::Owned(shape) | Self::Named { shape, .. } => shape,
        }
    }

    pub fn label(&self) -> Option<&str> {
        match self { Self::Named { label, .. } => Some(label), _ => None }
    }

    pub fn owned_mut(&mut self) -> Option<&mut Shape> {
        match self {
            Self::Owned(shape) | Self::Named { shape, .. } => Some(shape),
            Self::Static(_) => None,
        }
    }
}

impl Serialize for Child {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.shape().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Child {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input {
            Named { label: String, shape: Box<Shape> },
            Shape(Box<Shape>),
        }
        Ok(match Input::deserialize(deserializer)? {
            Input::Named { label, shape } => Self::Named { label, shape },
            Input::Shape(shape) => Self::Owned(shape),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: Cow<'static, str>,
    pub optional: bool,
    pub shape: Child,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fields(pub Cow<'static, [Field]>);

impl Serialize for Fields {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for field in self.0.iter() {
            let key = if field.optional { format!("{}?", field.name) } else { field.name.to_string() };
            map.serialize_entry(&key, &field.shape)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entries = BTreeMap::<String, Shape>::deserialize(deserializer)?;
        let fields = entries
            .into_iter()
            .map(|(mut name, shape)| {
                let optional = name.ends_with('?');
                if optional {
                    name.pop();
                }
                Field {
                    name: name.into(),
                    optional,
                    shape: Child::Owned(Box::new(shape)),
                }
            })
            .collect::<Vec<_>>();
        Ok(Self(fields.into()))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum Literal {
    String(Cow<'static, str>),
    Number(f64),
    Bool(bool),
    Null,
}
