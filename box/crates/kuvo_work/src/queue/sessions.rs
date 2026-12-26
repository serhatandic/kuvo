use kuvo_engine::{ListedRow, LocalSessions, SessionCatalog};

/// Work Queue views read the engine's immutable in-memory catalog.
#[derive(Default)]
pub(super) struct Sessions(SessionCatalog);

impl Sessions {
    pub fn read(sessions: &LocalSessions) -> Self {
        Self(sessions.catalog())
    }

    pub(crate) fn known_title(&self, id: &str) -> Option<&str> {
        self.0.title(id)
    }

    pub fn row(&self, id: &str) -> Option<ListedRow<'_>> {
        self.0.row(id)
    }

    pub fn rows(&self) -> impl Iterator<Item = (&str, ListedRow<'_>)> {
        self.0.rows()
    }

    pub fn title(&self, id: &str) -> &str {
        self.known_title(id).unwrap_or("New Session")
    }

    pub fn started_by(&self, id: &str) -> Option<&str> {
        self.0.line(id).next_back()
    }

    pub fn under<'a>(&'a self, root: &str, mut id: &'a str) -> bool {
        for _ in 0..20 {
            if self.0.line(id).any(|ancestor| ancestor == root) {
                return true;
            }
            let Some(parent) = self.0.line(id).next_back() else {
                return false;
            };
            id = parent;
        }
        false
    }

    /// Since when it waits for the person. Not said before the coding agents were asked: a list kept
    /// from the last run names questions that may be answered.
    pub fn asks(&self, row: &ListedRow<'_>) -> Option<i64> {
        if row.ask_for_bot() || self.0.pending().iter().any(|part| part == "bridge") { return None; }
        row.fact("asked")?.as_f64().map(|at| at as i64)
    }

    /// At work by the box's one rule: never only a command left running (#5751).
    pub fn at_work(&self, id: &str) -> bool {
        self.0.at_work(id)
    }
}
