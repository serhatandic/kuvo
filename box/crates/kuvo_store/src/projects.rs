//! The project list envelope; legacy project fields are preserved for editing.
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{io, path::Path};

#[derive(Default, Deserialize)]
pub struct ProjectList<T = Value> {
    #[serde(flatten)]
    pub fields: Map<String, Value>,
    pub projects: Vec<T>,
}

impl<T: serde::de::DeserializeOwned> ProjectList<T> {
    pub fn read(path: &Path) -> io::Result<Option<Self>> {
        crate::files::read_json(path)
    }
}
