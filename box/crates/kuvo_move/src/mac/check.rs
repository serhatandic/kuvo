//! Read the historical schema as data, never by starting a particular OpenCode binary.
use super::{database, engine, invalid};
use crate::Error;
use kuvo_store::sqlite;
use std::{path::Path, time::Duration};

#[derive(Debug, Default)]
pub(super) struct LeftOut {
    pub sessions: Vec<String>,
    pub messages: u64,
}

/// The fields the historical OpenCode history reader decodes. JSON fields are
/// mended before this check; rows with invalid scalar fields cannot be read.
pub(super) fn validate(data: &Path) -> Result<LeftOut, Error> {
    let mut left = LeftOut::default();
    for path in engine::databases(data)? {
        let unreadable = {
            let db = sqlite::open_index(&path, Duration::from_secs(3))?;
            if engine::schema(&db)?.is_none() {
                continue;
            }
            let mut rules = vec![
                "id IS NULL OR typeof(id) <> 'text' OR id = ''".to_owned(),
                "project_id IS NULL OR typeof(project_id) <> 'text' OR project_id = ''".to_owned(),
                "typeof(cost) NOT IN ('real','integer','null')".to_owned(),
            ];
            for field in ["parent_id", "directory", "title", "agent", "idle_outcome"] {
                rules.push(format!("typeof({field}) NOT IN ('text','null')"));
            }
            for field in [
                "tokens_input",
                "tokens_output",
                "tokens_reasoning",
                "tokens_cache_read",
                "tokens_cache_write",
                "time_created",
                "time_updated",
                "time_busy",
                "time_idle",
                "time_viewed",
                "time_compacting",
                "time_archived",
            ] {
                rules.push(format!("typeof({field}) NOT IN ('integer','null')"));
            }
            let count: usize =
                db.query_row("SELECT count(*) FROM session_v2", [], |row| row.get(0))?;
            let mut query = db.prepare(&format!(
                "SELECT id FROM session_v2 WHERE {}",
                rules.join(" OR ")
            ))?;
            let ids = query
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            if !ids.is_empty() && ids.len() == count {
                return Err(invalid("None of the staged conversations could be read."));
            }
            ids
        };
        if !unreadable.is_empty() {
            let (names, messages) = database::leave_out(&path, &unreadable)?;
            left.sessions.extend(names);
            left.messages += messages;
        }
    }
    Ok(left)
}
