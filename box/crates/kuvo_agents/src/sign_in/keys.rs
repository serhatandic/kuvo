//! A key being added, from when it's asked for until it's saved. Nothing of it is saved once it's given
//! up, whatever it waits for: its agent's program, or whose key it is. It's given up by the name its
//! client gave it (an `attempt`, as a sign-in's), or with everything under way for its account.

use std::{collections::VecDeque, io, sync::{Arc, Mutex, MutexGuard, atomic::{AtomicBool, Ordering}}};

use tokio_util::sync::CancellationToken;

/// How the names clients give start. (A sign-in's, which the box gives, start with `att_`.)
const NAMED: &str = "key_";
/// Of the last names given up that no key came with yet: a cancel can overtake its key on the way.
const EARLY: usize = 16;

tokio::task_local! {
    static ADDED: Arc<Key>;
}

/// The keys being added.
#[derive(Clone, Default)]
pub struct Keys(Arc<Mutex<Known>>);

#[derive(Default)]
struct Known {
    going: Vec<Going>,
    early: VecDeque<String>,
}

struct Going {
    account: String,
    attempt: Option<String>,
    key: Arc<Key>,
}

#[derive(Default)]
pub(crate) struct Key {
    stop: CancellationToken,
    /// Its agent writes it now: it's too late to give it up.
    saving: AtomicBool,
    /// Nothing of it runs any more.
    over: CancellationToken,
}

/// One being added, over once this is dropped.
pub struct Adding {
    keys: Keys,
    key: Arc<Key>,
}

impl Keys {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A key for `account`, given up already where its cancel came first.
    pub fn begin(&self, account: &str, attempt: Option<String>) -> Adding {
        let key = Arc::new(Key::default());
        let mut known = self.known();
        if let Some(early) = known.early.iter().position(|early| Some(early) == attempt.as_ref()) {
            known.early.remove(early);
            key.stop.cancel();
        }
        known.going.push(Going { account: account.to_owned(), attempt, key: key.clone() });
        Adding { keys: self.clone(), key }
    }

    /// Whether `attempt` is a key's name, not a sign-in's.
    pub fn named(attempt: &str) -> bool {
        attempt.starts_with(NAMED)
    }

    /// Gives up the key its client named `attempt`: what ends once nothing of it runs any more. None
    /// where none by that name is being added.
    pub fn cancel(&self, account: &str, attempt: &str) -> Option<CancellationToken> {
        let mut known = self.known();
        if let Some(going) = known.going.iter().find(|going| going.account == account && going.attempt.as_deref() == Some(attempt)) {
            going.key.stop.cancel();
            return Some(going.key.over.clone());
        }
        if Self::named(attempt) {
            known.early.push_back(attempt.to_owned());
            if known.early.len() > EARLY { known.early.pop_front(); }
        }
        None
    }

    /// Gives up every key being added to `account`.
    pub(crate) fn cancel_account(&self, account: &str) {
        for going in self.known().going.iter().filter(|going| going.account == account) {
            going.key.stop.cancel();
        }
    }
}

impl Adding {
    /// Cancelled as it's given up.
    pub fn stop(&self) -> &CancellationToken {
        &self.key.stop
    }

    /// `work` a person waits for, which adds the key: ended at once as it's given up, unless its agent
    /// already saves it (`saving`).
    pub(crate) async fn until_saved<T>(&self, work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
        let work = ADDED.scope(self.key.clone(), kuvo_os::process::while_someone_waits(work));
        tokio::select! {
            biased;
            done = work => done,
            () = async {
                self.key.stop.cancelled().await;
                if self.key.saving.load(Ordering::SeqCst) { std::future::pending::<()>().await }
            } => Err(given_up()),
        }
    }
}

impl Drop for Adding {
    fn drop(&mut self) {
        self.keys.known().going.retain(|going| !Arc::ptr_eq(&going.key, &self.key));
        self.key.over.cancel();
    }
}

/// An agent saves the key it's given next, unless it was given up. Asked right before that.
pub(crate) fn saving() -> io::Result<()> {
    ADDED.try_with(|key| {
        if key.stop.is_cancelled() { return Err(given_up()); }
        key.saving.store(true, Ordering::SeqCst);
        Ok(())
    }).unwrap_or(Ok(()))
}

pub(crate) fn given_up() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "The key wasn’t added: this sign-in was given up.")
}
