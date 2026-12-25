//! Wake-ups and watches canceled because the messages that set them were taken back, and put back
//! when those come back.

use std::io;

use kuvo_store::wakes::{Wake, Watch};
use serde::{Deserialize, Serialize};

use super::{Taken, Wakes, changes::Not, places::Kept};

/// A wake-up or watch as it was.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Canceled {
    Wake(Wake),
    Watch(Watch),
}

impl Canceled {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Wake(_) => "a wake-up it set",
            Self::Watch(_) => "a watch it set",
        }
    }

    /// How a step that set it says so (regular expressions): by Kuvo's mark on it, or in the words of
    /// `kuvo-wake` in a shell.
    fn set_as(&self) -> [String; 2] {
        match self {
            Self::Wake(Wake { letters, due, .. }) => {
                let words = if due.is_none() { "real absence \\(" } else { "Scheduled " };
                [format!("\"set\":\"[0-9.]+-{letters}[-\"]"), format!("{words}[0-9.]+-{letters}[- ]")]
            }
            Self::Watch(Watch { letters, .. }) => [format!("\"set\":\"{letters}\""), format!("Watching \\({letters}\\)")],
        }
    }
}

impl Wakes {
    /// Each that `session` has waiting, with how a step that set it says so.
    pub(crate) fn waiting_in(&self, session: &str) -> Kept<Vec<(Canceled, [String; 2])>> {
        let places = self.places();
        let Some(place) = places.place_of(session)? else { return Ok(Vec::new()) };
        // (Letters and digits alone: nothing in them is a pattern's.)
        let plain = |letters: &str| !letters.is_empty() && letters.bytes().all(|byte| byte.is_ascii_alphanumeric());
        places.read(|tables| {
            let wakes = tables.wakes(&place.id)?.into_iter().filter(|wake| plain(&wake.letters)).map(Canceled::Wake);
            let watches = tables.watches(&place.id)?.into_iter().filter(|watch| plain(&watch.letters)).map(Canceled::Watch);
            Ok(wakes.chain(watches).map(|each| { let set = each.set_as(); (each, set) }).collect())
        })
    }

    /// Whether they can be changed now: not while a version is on trial, as going back to the one
    /// before would lose that.
    pub(crate) fn changeable(&self) -> bool {
        matches!(*self.inner.taken.borrow(), Taken::Yes)
    }

    pub(crate) async fn cancel_again(&self, session: &str, canceled: &Canceled) -> io::Result<()> {
        if !self.changeable() { return Err(io::Error::other("Kuvo is still checking its update.")); }
        let done = self.change(session, false, || Ok(()), |tables, place| Ok(match canceled {
            Canceled::Wake(wake) => tables.remove_wake(&place.id, &wake.letters)?,
            Canceled::Watch(watch) => tables.remove_watch(&place.id, &watch.letters)?,
        })).await;
        match done {
            // (There's nothing of it, so none of that either.)
            Err(Not { words: None, .. }) => Ok(()),
            done => Ok(done.map(drop)?),
        }
    }

    pub(crate) async fn put_back(&self, session: &str, canceled: &Canceled) -> io::Result<()> {
        self.change(session, true, || Ok(()), |tables, place| {
            match canceled {
                Canceled::Wake(wake) if tables.wake(&place.id, &wake.letters)?.is_none() => {
                    tables.put_wake(&place.id, &Wake { sending: None, ..wake.clone() })?;
                }
                Canceled::Watch(watch) if tables.watch(&place.id, &watch.letters)?.is_none() => tables.put_watch(&place.id, watch)?,
                _ => {}
            }
            Ok(())
        }).await?;
        self.inner.waiting.send_modify(|count| *count = count.wrapping_add(1));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_that_was_canceled_comes_back_whole_and_once() {
        let home = tempfile::tempdir().unwrap();
        let bot = home.path().join("bots/bot_a");
        std::fs::create_dir_all(&bot).unwrap();
        std::fs::write(bot.join("session"), "ses_a").unwrap();
        let engine = kuvo_engine::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let wakes = Wakes::new(home.path(), engine, Taken::No.go_on(home.path()).unwrap());
        let due = super::super::now() + 86_400;
        let daily = wakes.add_wake("ses_a", due, Some("1d"), Some("CI".into()), "Look at CI.", || Ok(())).await.unwrap();
        wakes.add_watch("ses_a", "5m", "date", None, "Say so.").await.unwrap();
        wakes.add_for_return("ses_a", None, "Ask which.").await.unwrap();
        let all = || wakes.places().read(|tables| tables.all("bot_a")).unwrap().unwrap();
        let before = all();
        let waiting = wakes.waiting_in("ses_a").unwrap();
        // Each is found in what its step says, and in no other's.
        let said = [format!("Scheduled {} for noon", daily.name), format!("back after a real absence ({}).", before.wakes[1].name), format!("Watching ({}): every", before.watches[0].letters)];
        for (at, (_, words)) in waiting.iter().enumerate() {
            let found: Vec<bool> = said.iter().map(|said| words.iter().any(|words| regex::Regex::new(words).unwrap().is_match(said))).collect();
            assert_eq!(found, [at == 0, at == 1, at == 2]);
        }
        for (each, _) in &waiting { wakes.cancel_again("ses_a", each).await.unwrap(); }
        assert_eq!((all().wakes.len(), all().watches.len()), (0, 0));
        // (Kept in between as it's written down, and put back twice where Kuvo was stopped.)
        for (each, _) in waiting.iter().chain(&waiting) {
            let kept: Canceled = serde_json::from_value(serde_json::to_value(each).unwrap()).unwrap();
            wakes.put_back("ses_a", &kept).await.unwrap();
        }
        assert_eq!(all(), before);
    }
}
