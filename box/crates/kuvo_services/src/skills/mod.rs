//! Skills (`kuvo/skills*`, `kuvo/skill-trash*`, `kuvo/skill-library*`).

mod archive;
mod git_refs;
mod github;
pub mod library;
pub(crate) mod look;
pub mod names;
pub(crate) mod pasted;
#[cfg(test)]
pub(crate) mod stand_in;
pub mod store;
pub(crate) mod web;

use std::{path::Path, sync::Arc};

use kuvo_server::Registry;

pub const FEATURES: &[&str] = &["skills", "skills.trash"];

pub struct ResidentSkills {
    pub store: Arc<store::SkillStore>,
    pub library: Arc<library::SkillLibrary>,
    sweeper: tokio::task::JoinHandle<()>,
}

impl ResidentSkills {
    pub fn start(routes: &mut Registry, home: &Path, account_home: &Path, engine: Option<kuvo_engine::Engine>) -> Self {
        let mut store = store::SkillStore::for_home(home, account_home);
        if let Some(engine) = engine {
            store = store.with_engine(engine);
        }
        let store = Arc::new(store);
        let library = Arc::new(library::SkillLibrary::for_store(&store));
        let sweeper = store.start_trash_sweeper();
        store::register(routes, store.clone());
        library::register(routes, store.clone(), library.clone());
        Self { store, library, sweeper }
    }

    pub fn stop(self) {
        self.sweeper.abort();
    }
}
