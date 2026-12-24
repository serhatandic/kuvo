//! The bots and group chats pinned on top of the sidebar (`kuvo_store::pins`), as every client shows
//! them and changes them. The setup's choices carry them to the other computers.
use std::collections::BTreeSet;

use http::StatusCode;
use kuvo_peers::{directory::RecordScope, setup_lists::View};
use kuvo_protocol::routes::{delete_kuvo_pins_id as unpin, put_kuvo_pins_id as pin};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_services::setup_choices;
use kuvo_store::pins::{self, Now};
use serde_json::{Value, json};

use super::{Bots, routes::{body_of, typed}};

pub(super) const FEATURE: &str = "bots.pins";
const FULL: &str = "Nine are pinned. Unpin one first.";

/// The bots there are, as `kuvo/bots` lists them.
struct Listed {
    bots: BTreeSet<String>,
    /// A computer that never said its bots, away or not: one that isn't listed can be there.
    unheard: Option<String>,
    chief: Option<String>,
}

impl Listed {
    fn of(said: &Value, view: &View) -> Self {
        let ids = |rows: &Value| rows.as_array().into_iter().flatten().filter_map(|row| row["id"].as_str().map(str::to_owned)).collect::<Vec<_>>();
        Self {
            bots: ids(&said["bots"]).into_iter().chain(ids(&said["elsewhere"])).collect(),
            unheard: view.roster.members.iter()
                .find(|member| !said["elsewhere"].is_array() || !view.has_announcement(&member.key))
                .map(|member| member.name.clone()),
            chief: said["primaryBot"].as_str().map(str::to_owned),
        }
    }

    fn there(&self, id: &str, view: &View, now: i64) -> bool {
        self.unheard.is_some() || match id.split_once('_') {
            Some(("bot", _)) => self.bots.contains(id),
            Some(("grp", _)) => view.owner_of(RecordScope::Group, id, now).is_some(),
            _ => true,
        }
    }
}

impl Bots {
    /// What `kuvo/bots` says of the pins, beside the bots in `said`. None where they can't be read.
    pub(super) fn pins(&self, said: &Value) -> Option<Value> {
        let kept = pins::read(&self.inner.home).inspect_err(|error| eprintln!("Kuvo could not read what's pinned: {error}")).ok()?;
        let (view, now) = (self.inner.peers.view(), self.inner.peers.now());
        let listed = Listed::of(said, &view);
        let order = kept.order(&Now { chief: listed.chief.as_deref(), there: &|id| listed.there(id, &view, now) });
        let mut pins = json!({ "order": order, "most": pins::MOST });
        if let Some(waiting) = self.pins_waiting(&view, now) {
            pins["waiting"] = waiting;
        }
        Some(pins)
    }

    /// The main computer, where something pinned here hasn't got to it and won't by itself in a moment.
    fn pins_waiting(&self, view: &View, now: i64) -> Option<Value> {
        let main = view.roster.main.filter(|main| Some(*main) != view.roster.here)?;
        let updates = view.lacks(&main, FEATURE);
        if !updates && !view.away(&main) && !view.standing(main, now).away() {
            return None;
        }
        let waits = setup_choices::said(&self.inner.home, kuvo_store::now_ms()).waiting.keys().any(|key| kuvo_setup::choices::pinned(key).is_some());
        let name = &view.roster.members.iter().find(|member| member.key == main)?.name;
        waits.then(|| json!({ "computer": name, "updates": updates }))
    }

    /// Changes the pins, and says them as they are then.
    async fn change_pins(&self, change: impl FnOnce(&mut pins::Pins, &Now<'_>) -> Result<(), pins::Full> + Send + 'static) -> Result<Value, Refusal> {
        let bots = self.clone();
        let unsaved = |error: String| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, format!("It couldn’t be saved: {error}"));
        let changed = tokio::task::spawn_blocking(move || {
            let (said, _) = bots.said();
            let (view, now) = (bots.inner.peers.view(), bots.inner.peers.now());
            let listed = Listed::of(&said, &view);
            pins::change(&bots.inner.home, |pins| {
                // (Chief has a place until the first change, which says it: not made without knowing who that is.)
                if let Some(computer) = listed.unheard.as_deref().filter(|_| pins.untouched() && listed.chief.is_none()) {
                    return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, format!("Kuvo doesn’t know the bots on {computer} yet. Try again once it has been online.")));
                }
                change(pins, &Now { chief: listed.chief.as_deref(), there: &|id| listed.there(id, &view, now) })
                    .map_err(|pins::Full| Refusal::new(StatusCode::CONFLICT, FULL))
            }).map(|done| done.map(|()| bots.pins(&said)))
        }).await.map_err(|error| unsaved(error.to_string()))?.map_err(|error| unsaved(error.to_string()))?;
        let pins = changed?;
        setup_choices::look();
        self.changed();
        pins.ok_or_else(|| unsaved("what’s pinned can’t be read".into()))
    }
}

fn pinnable<T>(call: &kuvo_server::RouteCall<T>) -> Result<String, Refusal> {
    call.param("id").filter(|id| pins::can_be_pinned(id)).map(str::to_owned)
        .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "Only a bot or a group chat can be pinned."))
}

pub(super) fn register(bots: &Bots, routes: &mut Registry) {
    let here = bots.clone();
    routes.register::<pin::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let bots = here.clone();
        async move {
            let id = pinnable(&call)?;
            let before = body_of(&call)["before"].as_str().map(str::to_owned);
            Ok(RouteReply::json::<200>(typed(bots.change_pins(move |pins, now| pins.pin(&id, before.as_deref(), now)).await?)?))
        }
    });
    let here = bots.clone();
    routes.register::<unpin::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let bots = here.clone();
        async move {
            let id = pinnable(&call)?;
            Ok(RouteReply::json::<200>(typed(bots.change_pins(move |pins, now| {
                pins.unpin(&id, now);
                Ok(())
            }).await?)?))
        }
    });
}
