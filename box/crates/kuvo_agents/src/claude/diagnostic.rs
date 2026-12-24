//! Keep complete diagnostic lines from the current process and remove credentials before display.

pub(crate) use kuvo_store::credentials::redact;

const LIMIT: usize = 4000;

#[derive(Default)]
pub(super) struct Said {
    partial: String,
    last: Option<String>,
    cut: bool,
}

impl Said {
    pub fn add(&mut self, text: &str) {
        for line in text.split_inclusive('\n') {
            if self.partial.len() + line.len() > LIMIT {
                self.partial.clear();
                self.cut = true;
            }
            if !self.cut {
                self.partial.push_str(line);
            }
            if line.ends_with('\n') {
                self.finish_line();
            }
        }
    }

    fn finish_line(&mut self) {
        let line = self.partial.trim();
        if !self.cut
            && !line.is_empty()
            && !["at ", "Bun v", "Node.js v"]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        {
            self.last = Some(line.to_owned());
        }
        self.partial.clear();
        self.cut = false;
    }

    pub fn forget(&mut self) {
        self.cut |= !self.partial.is_empty();
        self.partial.clear();
        self.last = None;
    }

    /// The last whole line it said: one still coming when it stopped may be cut anywhere, even
    /// inside a secret, so it isn't said back.
    pub fn last(&self) -> Option<String> {
        self.last
            .as_deref()
            .map(|line| redact(line).chars().take(300).collect())
    }
}
