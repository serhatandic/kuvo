//! COMPAT(2027-03-11): The project list envelope; legacy project fields are preserved for editing.
//! Goes when all supported peers, clients and rollback releases use the replacement.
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

/// A project's name as everyone shows it: the one it's kept with, or (kept without one, as a
/// project moved from 0.7.2 is) its folder's. None for a folder without a name of its own (`/`).
pub fn project_name<'a>(name: Option<&'a str>, directory: &'a str) -> Option<&'a str> {
    name.filter(|name| !name.is_empty())
        .or_else(|| Path::new(directory).file_name().and_then(|name| name.to_str()))
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::project_name;

    #[test]
    fn a_project_is_named_by_its_own_name_else_its_folders() {
        assert_eq!(project_name(Some("Site"), "/work/web"), Some("Site"));
        // Kept without a name (moved from 0.7.2), or with an empty one: its folder names it.
        assert_eq!(project_name(None, "/work/web"), Some("web"));
        assert_eq!(project_name(Some(""), "/work/web"), Some("web"));
        assert_eq!(project_name(None, "/"), None);
    }
}
