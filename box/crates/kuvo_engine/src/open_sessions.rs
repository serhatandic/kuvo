//! The sessions someone has open here: each view of one follows its queue for as long as it's
//! shown, on any of their computers. Closed, or its app gone, the follow ends, and with it this.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Default)]
pub(crate) struct OpenSessions(Arc<Mutex<BTreeMap<String, usize>>>);

/// One view of a session, until this is dropped.
pub(crate) struct Open {
    all: OpenSessions,
    session: String,
}

impl OpenSessions {
    pub(crate) fn open(&self, session: &str) -> Open {
        *self.all().entry(session.to_owned()).or_default() += 1;
        Open { all: self.clone(), session: session.to_owned() }
    }

    pub(crate) fn contains(&self, session: &str) -> bool {
        self.all().contains_key(session)
    }

    fn all(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, usize>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let mut all = self.all.all();
        if let Some(views) = all.get_mut(&self.session) {
            *views -= 1;
            if *views == 0 {
                all.remove(&self.session);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_open_until_its_last_view_goes() {
        let open = OpenSessions::default();
        let (one, other) = (open.open("ses_a"), open.open("ses_a"));
        drop(one);
        assert!(open.contains("ses_a"));
        assert!(!open.contains("ses_b"));
        drop(other);
        assert!(!open.contains("ses_a"));
    }
}
