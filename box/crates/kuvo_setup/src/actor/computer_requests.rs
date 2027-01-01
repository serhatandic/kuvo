//! Add and unlink requests share the setup's authenticated forwarding mail.
//! The originating request alone holds the installer token. The main only sees its hash.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use hmac::{Hmac, Mac};
use kuvo_wire::{
    json::canonical,
    keys::{decode_exact, encode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::Sha256;
use tokio::{sync::oneshot, task::JoinSet, time::Instant};

use super::{changes, Command, Owner, RentalMail, Response, SetupHandle, Unlink};
use crate::{
    Error,
    edits::Submitter,
    installer::{self, Approval, Device},
    lease,
    model::{Position, Role, safe_token},
    random,
    seed::source::{Consent, Inventory, Prepared, Selection},
    storage::Files,
};

const AREA: &str = "addComputer";
const CHANGED: &str = "The setup changed. Refresh it and try again.";
const NO_MAIN: &str = "This computer can't reach your main computer.";
const UNPAIRED: &str = "Pair this device before adding a computer.";
pub(crate) const OVER_SSH: &str = "Computers are no longer added over SSH. Use the code in Add a Computer.";
const RETRY: Duration = Duration::from_secs(5);
/// How old and how far ahead a paired device's forwarded operation may be when it's decided.
const ACT_MEMORY: u64 = 600_000;
const AHEAD: u64 = 60_000;

type Reply = oneshot::Sender<Result<Response, Error>>;

pub(crate) enum ComputerRequest {
    Checklist,
    CancelRentalOffer { key: String, unbound: bool },
    RentalOffer { invite: String, key: String, place: String },
    Offer {
        invite: String,
        selection: Selection,
        /// The key of the computer it's for, once that's approved. Asked again with it, the main
        /// adds it to the invitation it made.
        approved: Option<String>,
    },
    /// Whether the main computer can add another.
    AddPage,
    Unlink {
        key: String,
        request: Unlink,
    },
    /// A computer's new name, made where the names are kept.
    Rename {
        key: String,
        name: String,
    },
    /// The analytics switch, or that the first-launch note was shown, for all the setup's computers.
    /// `seen`: which change of the setup's value this computer had when it was made.
    Analytics { enabled: Option<bool>, noted: bool, seen: u64 },
    /// Your instructions for every session, for all the setup's computers. `seen`, for one made
    /// earlier: which change of the setup's value it's for, so that it never undoes a later one.
    Instructions { text: String, seen: Option<u64> },
    /// What this computer had of its own as it joined.
    ImportInstructions { text: String, more: bool },
    Subagents { before: Value, after: Value, seen: Option<u64> },
    /// `joined`: it brings them along, not late from before the setup kept them.
    ImportSubagents { agents: Map<String, Value>, joined: bool },
    QueueUse { enabled: bool, seen: Option<u64> },
}

impl ComputerRequest {
    fn allowed_for(&self) -> Duration {
        Duration::from_secs(match self {
            Self::Checklist => 20,
            Self::Offer { .. } | Self::RentalOffer { .. } | Self::CancelRentalOffer { .. } => 45,
            Self::AddPage => 20,
            Self::Unlink { .. } | Self::Rename { .. } => 45,
            Self::Analytics { .. } | Self::Instructions { .. } | Self::ImportInstructions { .. } | Self::Subagents { .. } | Self::ImportSubagents { .. } | Self::QueueUse { .. } => 20,
        })
    }

    fn outgoing(&self, at: u64, id: String, position: &Position, by: Submitter) -> Outgoing {
        let of = |mut body: Value, seen: &Option<u64>| {
            if let Some(seen) = seen {
                body["seen"] = json!(seen);
            }
            body
        };
        if let Self::QueueUse { enabled, seen } = self {
            let (area, method, item) = ("queueUse".into(), "PUT".into(), "switch".into());
            return Outgoing { act: Act { id, at, area, method, item, body: of(json!({"enabled": enabled}), seen) }, grant: None };
        }
        if let Self::ImportSubagents { agents, joined } = self {
            let (area, method, item) = ("subagents".into(), "PUT".into(), "import".into());
            return Outgoing { act: Act { id, at, area, method, item, body: json!({"agents":agents, "joined":joined}) }, grant: None };
        }
        if let Self::Subagents { before, after, seen } = self {
            let (area, method, item) = ("subagents".into(), "PUT".into(), "library".into());
            return Outgoing { act: Act { id, at, area, method, item, body: of(json!({"before":before,"after":after}), seen) }, grant: None };
        }
        if let Self::ImportInstructions { text, more } = self {
            let (area, method, item) = (super::instructions::IMPORT.into(), "PUT".into(), "text".into());
            return Outgoing { act: Act { id, at, area, method, item, body: json!({"text": text, "more": more}) }, grant: None };
        }
        if let Self::Instructions { text, seen } = self {
            let (area, method, item) = ("instructions".into(), "PUT".into(), "text".into());
            return Outgoing { act: Act { id, at, area, method, item, body: of(json!({"text": text}), seen) }, grant: None };
        }
        if let Self::Analytics { enabled, noted, seen } = self {
            let mut body = json!({"noted": noted, "seen": seen});
            if let Some(enabled) = enabled {
                body["enabled"] = json!(enabled);
            }
            let (area, method, item) = ("analytics".into(), "PUT".into(), "switch".into());
            return Outgoing { act: Act { id, at, area, method, item, body }, grant: None };
        }
        // A computer's own change goes as a "computers" act, a paired device's with its grant.
        let change = match self {
            Self::Unlink { key, request } => {
                Some(("DELETE", key, json!(request), request.operation().unwrap_or(&id)))
            }
            Self::Rename { key, name } => Some(("PATCH", key, json!({"name": name}), id.as_str())),
            _ => None,
        };
        if let Some((method, key, body, operation)) = change {
            let grant = matches!(by, Submitter::Paired { .. }).then(|| ForwardGrant {
                setup: position.id.clone(),
                operation: operation.to_owned(),
                submitter: by,
            });
            return Outgoing {
                act: Act {
                    id,
                    at,
                    area: "computers".into(),
                    method: method.into(),
                    item: key.clone(),
                    body,
                },
                grant,
            };
        }
        let (method, item, input) = match self {
            Self::Checklist => ("GET", "credentials".into(), None),
            Self::RentalOffer { invite, key, place } => ("POST", "rentalOffer".into(), Some(json!({
                "invite":invite, "key":key, "place":place
            }))),
            Self::CancelRentalOffer { key, unbound } => {
                let mut input = json!({"key":key});
                if *unbound { input["unbound"] = json!(true); }
                ("DELETE", "rentalOffer".into(), Some(input))
            }
            Self::Offer { invite, selection, approved } => {
                let mut input = json!({"invite": invite, "credentials": selection.ids()});
                if let Some(key) = approved {
                    input["approved"] = json!(key);
                }
                ("POST", "code".into(), Some(input))
            }
            Self::AddPage => ("GET", "add".into(), None),
            Self::Unlink { .. } | Self::Rename { .. } | Self::Analytics { .. } | Self::Instructions { .. } | Self::ImportInstructions { .. } | Self::Subagents { .. } | Self::ImportSubagents { .. } | Self::QueueUse { .. } => unreachable!(),
        };
        let actor = match by {
            Submitter::Computer => None,
            Submitter::Paired { key, pairing } => Some(Device { key, pairing }),
        };
        Outgoing {
            act: Act {
                id,
                at,
                area: AREA.into(),
                method: method.into(),
                item,
                body: json!(Scope {
                    setup: position.id.clone(),
                    epoch: position.epoch,
                    actor,
                    input
                }),
            },
            grant: None,
        }
    }

    fn mutates(&self) -> bool {
        match self {
            // A cancellation is rechecked by the holder until the broker
            // accepts it. Never replay it from a spool in another term.
            Self::Checklist | Self::AddPage | Self::RentalOffer { .. } | Self::CancelRentalOffer { .. } => false,
            Self::Offer { .. } | Self::Unlink { .. } | Self::Rename { .. } => true,
            Self::Analytics { .. } | Self::Instructions { .. } | Self::ImportInstructions { .. } | Self::Subagents { .. } | Self::ImportSubagents { .. } | Self::QueueUse { .. } => false,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Act {
    id: String,
    at: u64,
    area: String,
    method: String,
    item: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    body: Value,
}

impl Act {
    fn valid_id(&self) -> bool {
        self.id
            .strip_prefix("wqa_")
            .is_some_and(|id| safe_token(id, 16, 40))
    }

    fn legacy_rental(&self, position: &Position, owner: &Owner) -> Option<Outgoing> {
        if self.area != AREA || self.item != "rentalOffer" || self.method != "POST" { return None; }
        let scope = serde_json::from_value(self.body.clone()).ok()?;
        let ComputerRequest::RentalOffer { invite, key, place } = self.addition(&scope)? else { return None };
        let roster = owner.roster().ok()?;
        if roster.left.contains(&key) || super::adding::spent(&roster, &place, &key) { return None; }
        let request = ComputerRequest::Offer { invite, approved: Some(key), selection: Selection::default() };
        let id = format!("wqa_{}", encode(&random::<16>().ok()?));
        let mut outgoing = request.outgoing(lease::wall(), id, position, Submitter::Computer);
        outgoing.act.body["input"]["place"] = json!(place);
        Some(outgoing)
    }

    fn addition(&self, scope: &Scope) -> Option<ComputerRequest> {
        match (self.method.as_str(), self.item.as_str()) {
            ("GET", "credentials") => Some(ComputerRequest::Checklist),
            // A main upgraded while a compatibility request was in
            // flight must still enforce the place at issue and admission.
            ("POST", "rentalOffer" | "code") if self.item == "rentalOffer"
                || scope.input.as_ref().is_some_and(|input| input.get("place").is_some()) => {
                let input = scope.input.as_ref()?;
                if scope.actor.is_some() || !Selection::read(input.get("credentials").cloned())?.empty() {
                    return None;
                }
                let field = |name: &str| input[name].as_str().filter(|text| decode_exact::<32>(text).is_some()).map(String::from);
                let key = field(if self.item == "code" { "approved" } else { "key" })?;
                Some(ComputerRequest::RentalOffer { invite: field("invite")?, key, place: field("place")? })
            }
            ("DELETE", "rentalOffer") if scope.actor.is_none() => {
                let input = scope.input.as_ref()?;
                let key = input["key"].as_str()?;
                decode_exact::<32>(key)?;
                Some(ComputerRequest::CancelRentalOffer { key: key.into(), unbound: input["unbound"] == true })
            }
            ("POST", "code") => {
                let given = scope.input.as_ref()?;
                Some(ComputerRequest::Offer {
                    invite: given["invite"]
                        .as_str()
                        .filter(|id| safe_token(id, 43, 43))?
                        .into(),
                    selection: Selection::read(given.get("credentials").cloned())?,
                    approved: match given.get("approved") {
                        Some(key) => Some(key.as_str().filter(|key| decode_exact::<32>(key).is_some())?.into()),
                        None => None,
                    },
                })
            }
            ("GET", "add") => Some(ComputerRequest::AddPage),
            _ => None,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct ForwardGrant {
    setup: String,
    operation: String,
    submitter: Submitter,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScopedAct {
    act: Act,
    grant: ForwardGrant,
    owner: String,
    #[serde(default)]
    replay_only: bool,
}

struct Outgoing {
    act: Act,
    grant: Option<ForwardGrant>,
}

impl Outgoing {
    /// The mail for `to`; a paired device's change goes only as a replay of what was decided
    /// once the device lost access here.
    fn envelope(&self, to: &str, link: &crate::model::Link) -> Value {
        let act = &self.act;
        match &self.grant {
            Some(grant) => {
                let replay = !grant.submitter.current(link);
                json!({"scopedAct": {"act": act, "grant": grant, "owner": to, "replayOnly": replay}, "at": act.at})
            }
            None => json!({"act": act, "at": act.at}),
        }
    }

    fn spool(&self, to: &str, key: &[u8; 32]) -> Value {
        let act = &self.act;
        match &self.grant {
            Some(grant) => {
                let mut mac =
                    Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key size");
                mac.update(b"kuvo-relay-scoped-spool-v1\0");
                mac.update(canonical(&json!([to, [act, grant]])).as_bytes());
                let seal = encode(&mac.finalize().into_bytes());
                json!({"formatVersion": 1, "to": to, "scopedAct": act, "grant": grant, "seal": seal})
            }
            None => json!({"formatVersion": 1, "to": to, "act": act}),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Scope {
    setup: String,
    epoch: u64,
    actor: Option<Device>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<Value>,
}

impl Scope {
    fn by(&self) -> Submitter {
        match &self.actor {
            Some(actor) => Submitter::Paired {
                key: actor.key.clone(),
                pairing: actor.pairing.clone(),
            },
            None => Submitter::Computer,
        }
    }

    fn in_setup(&self, position: &Position) -> bool {
        self.setup == position.id && self.epoch == position.epoch
    }
}

struct Pending {
    position: Position,
    outgoing: Outgoing,
    deadline: Instant,
    next: Instant,
    retry: Duration,
    reply: Reply,
    spool: Option<String>,
}

impl Pending {
    fn finish(self, files: &Files, result: Response) {
        if let Some(path) = self.spool
            && let Err(error) = files.remove(&path)
        {
            eprintln!("clearing installer request: {error}");
        }
        let _ = self.reply.send(Ok(result));
    }
}

#[derive(Default)]
pub(super) struct Forwarding {
    pub(super) jobs: JoinSet<Finished>,
    active: HashSet<(String, String)>,
    pending: HashMap<String, Pending>,
}

impl Forwarding {
    pub(super) fn importing_subagents(&self) -> bool {
        self.pending.values().any(|pending| pending.outgoing.act.area == "subagents" && pending.outgoing.act.item == "import")
    }
    pub(super) fn on_its_way(&self, area: &str) -> bool {
        self.pending.values().any(|pending| pending.outgoing.act.area == area)
    }
    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

enum Where {
    Local(Reply),
    Peer {
        from: String,
        request: String,
    },
}

pub(super) struct Finished {
    destination: Where,
    position: Position,
    by: Submitter,
    result: PreparedRequest,
}

enum PreparedRequest {
    Checklist(Value),
    Offer {
        invite: String,
        seed: Option<Prepared>,
        approval: Option<Approval>,
    },
    Failed(Response),
}

impl SetupHandle {
    /// The signed installer recovery entry remains until this exact
    /// computer has saved membership and acknowledged activation.
    pub fn rental_provisional(&self, key: &str, expected: &str) -> Option<bool> {
        let view = self.views.borrow();
        if view.work_queue.as_ref()?.id != expected { return None; }
        view.manage.setup.as_ref()?.boxes.iter().find(|peer| peer.key == key).map(|peer| peer.provisional)
    }

    /// Who took this place, and whether it is still provisional. A
    /// retired admission also counts unless it ended before activation.
    pub fn rental_admission(&self, place: &str, expected: &str) -> Option<(String, bool)> {
        let view = self.views.borrow();
        if view.work_queue.as_ref()?.id != expected { return None; }
        let key = view.rental_places.get(place)?;
        let provisional = view.manage.setup.as_ref()?.boxes.iter()
            .any(|peer| peer.key == *key && peer.provisional);
        Some((key.clone(), provisional))
    }

    /// Only a positive receipt from the current main frees a rental place.
    pub async fn cancel_rental_offer(&self, peer: [u8; 32], expected: &str, unbound: bool) -> Result<bool, Error> {
        if self.queue_setup().is_none_or(|scope| scope.id != expected) { return Err(Error::Conflict); }
        let request = ComputerRequest::CancelRentalOffer { key: encode(&peer), unbound };
        let answer = self.request_command(Command::ComputerViaMain(request, Submitter::Computer)).await?;
        if answer.status != 200 { return Err(Error::Conflict); }
        Ok(answer.value["cancelled"] == true)
    }

    /// Only the buying setup can process an irreversible broker tombstone. Use the ordinary
    /// signed membership removal; the provider, not this device, owns erasing the disk.
    pub async fn rental_revoke(&self, peer: [u8; 32], expected: &str) -> Result<bool, Error> {
        if self.queue_setup().is_none_or(|scope| scope.id != expected) { return Err(Error::Conflict); }
        let key = encode(&peer);
        // (Nobody decides about files here, and the provider erases it either way.)
        let request = Unlink::wiping(false).whatever_it_has();
        if let Some(answer) = self.unlink_main(&key, &request, Submitter::Computer).await.map_err(|_| Error::Conflict)? {
            return Ok(answer.status == 200 || answer.status == 202);
        }
        let answer = self.request_command(Command::ComputerViaMain(ComputerRequest::Unlink { key, request }, Submitter::Computer)).await?;
        Ok(answer.status == 200 || answer.status == 202)
    }

    /// Get the main's ordinary installer invitation with no agent credentials selected, then
    /// seal it to the computer key bound by the rental claim. The broker only sees ciphertext.
    /// An installer invitation sealed to a rented computer's key, with the name it joins as
    /// (`name`, picked by the account's main computer; an older one sends none).
    pub async fn rental_offer(&self, peer: [u8; 32], expected: &str, name: Option<String>, place: String) -> Result<(String, u64), Error> {
        if self.queue_setup().is_none_or(|scope| scope.id != expected) { return Err(Error::Conflict); }
        let token = encode(&random::<24>()?);
        let request = ComputerRequest::RentalOffer {
            invite: installer::hash(&token), key: encode(&peer), place,
        };
        let offer = self.request_command(Command::ComputerViaMain(request, Submitter::Computer)).await?;
        let reply = installer::complete_offer(offer, token)?;
        if reply.status != 201 { return Err(Error::Conflict); }
        let code = reply.value["code"].as_str().ok_or(Error::Invalid("rental invitation"))?;
        let expiry = reply.value["expires"].as_u64().ok_or(Error::Invalid("rental invitation expiry"))?;
        let mail = RentalMail::Offer { code: code.into(), name };
        Ok((self.seal_rental(peer, expected, mail).await?, expiry))
    }

    /// Let this boot recover a lost final installer reply through the broker.
    pub async fn rental_activation(&self, peer: [u8; 32], expected: &str) -> Result<String, Error> {
        self.seal_rental(peer, expected, RentalMail::Activation).await
    }

    async fn seal_rental(&self, peer: [u8; 32], expected: &str, mail: RentalMail) -> Result<String, Error> {
        let sealed = self.request_command(Command::SealRental { peer, setup: expected.into(), mail }).await?;
        if sealed.status != 200 { return Err(Error::Conflict); }
        Ok(sealed.value.to_string())
    }

    pub(crate) async fn installer_on_main(
        &self,
        selection: Selection,
        approved: Option<String>,
        by: Submitter,
    ) -> Result<Response, Error> {
        let token = encode(&random::<24>()?);
        let offer = self
            .request_command(Command::ComputerViaMain(
                ComputerRequest::Offer {
                    invite: installer::hash(&token),
                    selection,
                    approved,
                },
                by,
            ))
            .await?;
        installer::complete_offer(offer, token)
    }

    /// Has the main note that the computer with `key` may use the invitation it made.
    pub(crate) async fn approve_on_main(
        &self,
        invite: String,
        selection: Selection,
        key: String,
        by: Submitter,
    ) -> Result<Response, Error> {
        let request = ComputerRequest::Offer { invite, selection, approved: Some(key) };
        self.request_command(Command::ComputerViaMain(request, by)).await
    }
}

impl Owner {
    pub(super) async fn begin_computer_request(
        &mut self,
        mut request: ComputerRequest,
        by: Submitter,
        reply: Reply,
    ) -> Result<(), Error> {
        if matches!(request, ComputerRequest::AddPage)
            && !self.link.setup().is_ok_and(|setup| setup.role == Role::Member)
        {
            let _ = reply.send(Ok(self.add_page()));
            return Ok(());
        }
        let Ok(setup) = self.link.setup() else {
            let _ = reply.send(Ok(refused(409, CHANGED)));
            return Ok(());
        };
        if !by.current(&self.link) {
            let message = match request {
                ComputerRequest::Unlink { .. } | ComputerRequest::Rename { .. } => {
                    "The submitting device no longer has access."
                }
                _ => UNPAIRED,
            };
            let _ = reply.send(Ok(refused(403, message)));
            return Ok(());
        }
        let position = setup.position.clone();
        if setup.role == Role::Primary {
            if let ComputerRequest::CancelRentalOffer { key, unbound } = request {
                let _ = reply.send(self.cancel_rental_offer(&key, unbound).await);
            } else if let ComputerRequest::Unlink { key, request } = request {
                let _ = reply.send(self.unlink_computer(key, request, by).await);
            } else if let ComputerRequest::Rename { key, name } = request {
                let _ = reply.send(self.rename_computer(key, name, by).await);
            } else if let Some((invite, consent, approval)) = self.known_offer(&request) {
                let _ = reply.send(self.issue_installer_offer(invite, consent, approval, by).await);
            } else if self.forwarding.jobs.len() >= 32 {
                let _ = reply.send(Ok(refused(503, "Too many installer requests are waiting.")));
            } else {
                self.prepare_add(request, position, by, Where::Local(reply));
            }
            return Ok(());
        }
        let Some(target) = self
            .host(&position.primary)
            .filter(|_| self.forwarding.pending.len() < 32)
        else {
            let _ = reply.send(Ok(refused(503, NO_MAIN)));
            return Ok(());
        };
        if let ComputerRequest::Unlink { key, request } = &mut request {
            let refused = if !request.valid() {
                Some(refused(400, "Send a valid removal request."))
            } else if decode_exact::<32>(key).is_none() {
                Some(refused(404, "That isn’t one of your computers."))
            } else if self.link.disabled(&self.roster()?, &self.own()?.public) {
                Some(refused(409, CHANGED))
            } else {
                None
            };
            if let Some(answer) = refused {
                let _ = reply.send(Ok(answer));
                return Ok(());
            }
            request.bind_operation()?;
        }
        if self.handle.heard.get().is_some_and(|peers| peers.view().away(&target.key)) {
            let roster = self.roster()?;
            let name = |key: &str| {
                roster.boxes.iter().find(|peer| peer.key == key)
                    .map(|peer| peer.name.as_str()).filter(|name| !name.is_empty())
            };
            let main = name(&position.primary).unwrap_or("your main computer");
            let change = match &request {
                ComputerRequest::Rename { key, .. } => Some((
                    "renameMainAway", format!("{} wasn't renamed", name(key).unwrap_or("that computer")),
                )),
                ComputerRequest::Unlink { key, .. } => Some((
                    "unlinkMainAway", format!("{} wasn't unlinked", name(key).unwrap_or("that computer")),
                )),
                ComputerRequest::CancelRentalOffer { .. } | ComputerRequest::RentalOffer { .. } => {
                    let _ = reply.send(Ok(refused(503, NO_MAIN)));
                    return Ok(());
                }
                ComputerRequest::Offer { approved: Some(_), .. } => Some((
                    "approveMainAway", "the computer wasn't added".to_owned(),
                )),
                _ => None,
            };
            if let Some((kind, outcome)) = change {
                let message = format!("This computer can't reach {main}, so {outcome}. Try again once {main} is back.");
                let _ = reply.send(Ok(Response {
                    status: 503,
                    value: json!({"kind": kind, "message": message}),
                }));
                return Ok(());
            }
        }
        let sent = Instant::now();
        let deadline = sent + request.allowed_for();
        let id = format!("wqa_{}", encode(&random::<16>()?));
        // COMPAT(2027-03-11): An older main computer takes a repeated "on" again, after a newer
        // "off" too, so it's sent there once.
        // Goes when all supported peers take each change once.
        let once = matches!(request, ComputerRequest::Analytics { enabled: Some(true), .. })
            && !self.knows_feature(&target.key, changes::FEATURE);
        let at = self.changes.number(lease::wall());
        let outgoing = request.outgoing(at, id.clone(), &position, by);
        self.replace_pending(&outgoing.act);
        let spool = if request.mutates() {
            let path = format!("run/work-queue/forward/{id}.json");
            if self
                .files
                .write(&path, &outgoing.spool(&position.primary, &self.own()?.key))
                .is_err()
            {
                let _ = reply.send(Ok(refused(503, NO_MAIN)));
                return Ok(());
            }
            Some(path)
        } else {
            None
        };
        self.send(&target, outgoing.envelope(&position.primary, &self.link))
            .await;
        self.forwarding.pending.insert(
            id,
            Pending {
                position,
                outgoing,
                deadline,
                next: if once { deadline } else { sent + RETRY },
                retry: RETRY,
                reply,
                spool,
            },
        );
        Ok(())
    }

    fn prepare_add(
        &mut self,
        request: ComputerRequest,
        position: Position,
        by: Submitter,
        destination: Where,
    ) {
        let files = self.files.clone();
        self.forwarding.jobs.spawn(async move {
            let result = match request {
                ComputerRequest::Checklist => {
                    PreparedRequest::Checklist(Inventory::read(&files).await.checklist())
                }
                ComputerRequest::Offer { invite, selection, approved } if selection.empty() => {
                    PreparedRequest::Offer { invite, seed: None, approval: approved.map(Approval::Key) }
                }
                ComputerRequest::Offer { invite, selection, approved } => {
                    let inventory = Inventory::read(&files).await;
                    match inventory.capture(&files, &selection) {
                        Ok(seed) => PreparedRequest::Offer {
                            invite,
                            seed: Some(Prepared {
                                digest: selection.digest(),
                                seed,
                            }),
                            approval: approved.map(Approval::Key),
                        },
                        Err((status, message)) => PreparedRequest::Failed(refused(status, message)),
                    }
                }
                ComputerRequest::AddPage
                | ComputerRequest::RentalOffer { .. }
                | ComputerRequest::CancelRentalOffer { .. }
                | ComputerRequest::Unlink { .. }
                | ComputerRequest::Rename { .. }
                | ComputerRequest::Analytics { .. }
                | ComputerRequest::Instructions { .. }
                | ComputerRequest::ImportInstructions { .. }
                | ComputerRequest::Subagents { .. }
                | ComputerRequest::ImportSubagents { .. }
                | ComputerRequest::QueueUse { .. } => {
                    unreachable!("the setup owner answers these itself")
                }
            };
            Finished {
                destination,
                position,
                by,
                result,
            }
        });
    }

    /// An offer asked again, of an invitation made here: with the sign-ins and keys it holds already.
    fn known_offer(&self, request: &ComputerRequest) -> Option<(String, Consent, Option<Approval>)> {
        if let ComputerRequest::RentalOffer { invite, key, place } = request {
            return Some((invite.clone(), Consent::None, Some(Approval::Rental { key: key.clone(), place: place.clone() })));
        }
        let ComputerRequest::Offer { invite, selection, approved } = request else { return None };
        self.link.installer_invites.contains_key(invite).then(|| {
            let consent = if selection.empty() { Consent::None } else { Consent::Kept(selection.digest()) };
            (invite.clone(), consent, approved.clone().map(Approval::Key))
        })
    }

    pub(super) async fn receive_add_request(
        &mut self,
        from: &str,
        value: &Value,
    ) -> Result<(), Error> {
        let Ok(act) = serde_json::from_value::<Act>(value.clone()) else {
            return Ok(());
        };
        if act.area != AREA || !act.valid_id() {
            return Ok(());
        }
        let Ok(scope) = serde_json::from_value::<Scope>(act.body.clone()) else {
            return Ok(());
        };
        let Some(request) = act.addition(&scope) else {
            // COMPAT(2027-03-11): An older member still passes on an add over SSH, an answer to
            // one and a stop. Goes when no supported release sends them.
            if act.method == "DELETE" || act.method == "POST" && act.item != "code" {
                self.add_answer(from, &act.id, refused(404, OVER_SSH)).await;
            }
            return Ok(());
        };
        let now = lease::wall();
        if now.saturating_sub(act.at) > (request.allowed_for() + RETRY).as_millis() as u64
            || act.at > now + 15_000
            || self.forwarding.jobs.len() >= 32
        {
            return Ok(());
        }
        let by = scope.by();
        let Some(setup) = self
            .link
            .setup()
            .ok()
            .filter(|setup| setup.role == Role::Primary && scope.in_setup(&setup.position))
        else {
            self.add_answer(from, &act.id, refused(409, CHANGED)).await;
            return Ok(());
        };
        let position = setup.position.clone();
        if !by.current(&self.link) {
            self.add_answer(from, &act.id, refused(403, UNPAIRED)).await;
            return Ok(());
        }
        if let ComputerRequest::CancelRentalOffer { key, unbound } = &request {
            let answer = self.cancel_rental_offer(key, *unbound).await?;
            self.add_answer(from, &act.id, answer).await;
            return Ok(());
        }
        if let Some((invite, consent, approval)) = self.known_offer(&request) {
            let answer = self
                .issue_installer_offer(invite, consent, approval, by)
                .await?;
            self.add_answer(from, &act.id, answer).await;
            return Ok(());
        }
        if matches!(request, ComputerRequest::AddPage) {
            self.add_answer(from, &act.id, self.add_page()).await;
            return Ok(());
        }
        if self.forwarding.active.insert((from.into(), act.id.clone())) {
            self.prepare_add(
                request,
                position,
                by,
                Where::Peer {
                    from: from.into(),
                    request: act.id,
                },
            );
        }
        Ok(())
    }

    /// An unlink or rename a member passed on: its own, or a paired device's with its grant
    /// (TypeScript `takeScopedAct`), decided once for its operation and kept where moves carry it.
    pub(super) async fn receive_forwarded_change(
        &mut self,
        from: &str,
        unscoped: Option<&Value>,
        scoped: Option<&Value>,
    ) -> Result<(), Error> {
        let Some(peer) = self.host(from) else {
            return Ok(());
        };
        let now = lease::wall();
        let primary = self.link.setup().is_ok_and(|setup| setup.role == Role::Primary);
        let change = |act: &Act| {
            act.area == "computers" && matches!(act.method.as_str(), "DELETE" | "PATCH") && act.valid_id()
        };
        let own_change = |act: &Act| change(act) || (matches!(act.area.as_str(), "analytics" | "instructions" | super::instructions::IMPORT | "queueUse" | "subagents") && act.method == "PUT" && act.valid_id());
        let mut last = None;
        let (id, answer) = match (unscoped, scoped) {
            (Some(value), None) => {
                let Some(act) = parse_change_act(value).filter(|act| {
                    own_change(act) && primary && now.saturating_sub(act.at) <= 50_000 && act.at <= now + 15_000
                }) else {
                    return Ok(());
                };
                let id = act.id.clone();
                let answer;
                (answer, last) = self.take_change(from, act).await;
                (id, answer)
            }
            (None, Some(value)) => {
                let Some(given) = self.scoped_change(value).filter(|given| change(&given.act)) else {
                    return Ok(());
                };
                let id = given.act.id.clone();
                let Some(answer) = self.decide_scoped_change(given, primary, now).await? else {
                    return Ok(());
                };
                (id, answer)
            }
            _ => return Ok(()),
        };
        let mut acted = json!({"id": id, "status": answer.status, "value": answer.value});
        if let Some(last) = last {
            acted["last"] = json!(last);
        }
        self.send(&peer, json!({"acted": acted, "at": lease::wall()})).await;
        Ok(())
    }

    /// The one change on its way from here, as it goes.
    #[cfg(test)]
    pub(super) fn pending_act(&self) -> Option<Value> {
        self.forwarding.pending.values().next().map(|pending| json!(pending.outgoing.act))
    }

    /// What this main computer answers `act` from another one with.
    #[cfg(test)]
    pub(super) async fn answer_to(&mut self, from: &str, act: &Value) -> Value {
        let act = parse_change_act(act).unwrap();
        let id = act.id.clone();
        let (answer, last) = self.take_change(from, act).await;
        json!({"id": id, "status": answer.status, "value": answer.value, "last": last})
    }

    /// A computer's own change, taken once: the answer, and the last number taken from it for the
    /// same thing where this one is no newer.
    async fn take_change(&mut self, from: &str, act: Act) -> (Response, Option<u64>) {
        if let Some(answer) = self.changes.answered(from, &act.id) {
            return (answer, None);
        }
        let id = act.id.clone();
        if act.area == "analytics" {
            let (answer, last) = self.take_analytics(from, act.at, &act.body).await;
            if answer.status != 503 && last.is_none() {
                self.changes.remember(from, &id, &answer);
            }
            return (answer, last);
        }
        if act.area == super::instructions::IMPORT {
            let answer = match act.body["text"].as_str() {
                Some(text) => self.take_instructions(from, act.at, text, act.body["more"] == true).await.unwrap_or_else(|error| refused(503, &error.to_string())),
                None => refused(400, "Send the instructions' text."),
            };
            return (answer, None);
        }
        if act.area == "subagents" && act.item == "import" {
            let answer = match act.body["agents"].as_object() {
                Some(agents) => self.keep_subagent_import(from, agents.clone(), act.body["joined"] == true).await.unwrap_or_else(|error| refused(503, &error.to_string())),
                None => refused(400, "Send the subagents to import."),
            };
            return (answer, None);
        }
        if let Some(place) = changes::place(&act.area, &act.method, &act.item) {
            let last = changes::last(&self.link, from, &place);
            if act.at <= last {
                return match self.already(&act).await {
                    Some(answer) => (answer, None),
                    None => (refused(409, "It changed since you read it."), Some(last)),
                };
            }
            self.changes.taking = Some(changes::Taking { computer: from.to_owned(), place, at: act.at });
        }
        let mut answer = self.forwarded_change(act, Submitter::Computer).await;
        // (Written with the value; by itself where the value was that already.)
        if answer.status == 200 && self.changes.taking.is_some()
            && let Err(error) = self.commit(self.link.clone()).await
        {
            answer = refused(503, &error.to_string());
        }
        self.changes.taking = None;
        if answer.status != 503 {
            self.changes.remember(from, &id, &answer);
        }
        (answer, None)
    }

    /// The answer to a change taken before, or that another has made since: what it asks is so.
    async fn already(&mut self, act: &Act) -> Option<Response> {
        let sequence = |of: Option<(String, u64)>| of.map(|(setup, sequence)| Response::ok(json!({"setup": setup, "sequence": sequence})));
        match act.area.as_str() {
            "instructions" => super::instructions::is_kept(&self.link, act.body["text"].as_str()?).then(|| Response::ok(json!({}))),
            "queueUse" => (self.link.value(crate::SharedKind::SetupQueueUse)?["enabled"] == act.body["enabled"])
                .then(|| sequence(super::queue_use::revision(&self.link))).flatten(),
            "subagents" => (self.link.value(crate::SharedKind::SetupSubagents)?["agents"] == act.body["after"])
                .then(|| sequence(super::subagents::revision(&self.link))).flatten(),
            "computers" => {
                let name = act.body["name"].as_str()?;
                if self.link.value(crate::SharedKind::SetupNames)?[&act.item] != name {
                    return None;
                }
                Some(self.rename_computer(act.item.clone(), name.to_owned(), Submitter::Computer).await
                    .unwrap_or_else(|error| refused(503, &error.to_string())))
            }
            _ => None,
        }
    }

    /// A newer choice for the same thing takes the place of one still on its way, which is never
    /// sent again.
    fn replace_pending(&mut self, act: &Act) {
        let place = |act: &Act| if act.area == "analytics" && act.body.get("enabled").is_some() { Some("analytics".to_owned()) } else { changes::place(&act.area, &act.method, &act.item) };
        let Some(changed) = place(act) else { return };
        let older: Vec<_> = self.forwarding.pending.iter()
            .filter(|(_, pending)| pending.outgoing.grant.is_none() && place(&pending.outgoing.act).as_ref() == Some(&changed))
            .map(|(id, _)| id.clone())
            .collect();
        for id in older {
            if let Some(pending) = self.forwarding.pending.remove(&id) {
                pending.finish(&self.files, refused(409, "A newer change took its place."));
            }
        }
    }

    fn scoped_change(&self, value: &Value) -> Option<ScopedAct> {
        let readable = |value: &Value| {
            value
                .get("formatVersion")
                .is_none_or(|version| matches!(version.as_u64(), Some(0 | 1)))
        };
        if !readable(value) || !readable(&value["grant"]) || value["act"].get("action").is_some() {
            return None;
        }
        serde_json::from_value::<ScopedAct>(value.clone()).ok().filter(|given| {
            matches!(given.grant.submitter, Submitter::Paired { .. })
                && safe_token(&given.grant.operation, 1, 80)
                && self.own().is_ok_and(|own| own.public == given.owner)
                && self
                    .link
                    .setup()
                    .is_ok_and(|setup| setup.position.id == given.grant.setup)
        })
    }

    /// The decision for a paired device's unlink or rename: an earlier one for its operation, or
    /// one made now and kept. None where it isn't taken here (this computer doesn't lead the setup).
    async fn decide_scoped_change(
        &mut self,
        given: ScopedAct,
        primary: bool,
        now: u64,
    ) -> Result<Option<Response>, Error> {
        use kuvo_peers::forward_ledger::{
            Answer, EXPIRED, Earlier, Ledger, Operation, REVOKED, Reference,
        };
        let mut intent = json!(given.act);
        if let Some(fields) = intent.as_object_mut() {
            fields.remove("id");
            fields.remove("at");
        }
        let operation = Operation {
            setup: &given.grant.setup,
            operation: &given.grant.operation,
            owner: &given.owner,
            submitter: &given.grant.submitter,
            area: given.act.area.clone(),
            record: given.act.item.clone(),
            intent,
        };
        let record = if given.act.method == "PATCH" { "setupNames" } else { "membershipAndAccess" };
        let reference = Reference {
            kind: record.into(),
            id: Some(given.act.item.clone()),
            queue: None,
        };
        let ledger = Ledger::new(&self.files.path("run"), operation, Some(reference));
        let folder = self.files.path("run/owned-data/mutations");
        let kept = move |source| Error::File {
            action: "keeping a forwarded decision in",
            path: folder.clone(),
            source,
        };
        let answer = match ledger.earlier().map_err(&kept)? {
            Earlier::Answer(answer) => return Ok(Some(Response { status: answer.status, value: answer.value })),
            Earlier::None if given.replay_only || !given.grant.submitter.current(&self.link) => {
                Answer::refused(REVOKED)
            }
            Earlier::None if !primary => return Ok(None),
            Earlier::None
                if now.saturating_sub(given.act.at) > ACT_MEMORY || given.act.at > now + AHEAD =>
            {
                Answer::refused(EXPIRED)
            }
            Earlier::None => {
                ledger.claim().map_err(&kept)?;
                let done = self.forwarded_change(given.act, given.grant.submitter).await;
                Answer { status: done.status, value: done.value }
            }
        };
        ledger
            .decide(&answer, i64::try_from(now).unwrap_or(i64::MAX))
            .map_err(&kept)?;
        Ok(Some(Response { status: answer.status, value: answer.value }))
    }

    async fn forwarded_change(&mut self, act: Act, by: Submitter) -> Response {
        let done = if act.area == "queueUse" {
            let Some(enabled) = act.body["enabled"].as_bool() else {
                return refused(400, "Say whether to use the Work Queue.");
            };
            self.keep_queue_use(enabled, act.body["seen"].as_u64()).await
        } else if act.area == "subagents" {
            self.keep_subagents(act.body["before"].clone(), act.body["after"].clone(), act.body["seen"].as_u64()).await
        } else if act.area == "instructions" {
            let Some(text) = act.body["text"].as_str() else {
                return refused(400, "Send the instructions' text.");
            };
            self.keep_instructions(text.to_owned(), act.body["seen"].as_u64()).await
        } else if act.method == "PATCH" {
            let name = act.body["name"].as_str().unwrap_or_default().to_owned();
            self.rename_computer(act.item, name, by).await
        } else {
            match serde_json::from_value::<Option<Unlink>>(act.body) {
                Ok(request) => self.unlink_computer(act.item, request.unwrap_or_default(), by).await,
                Err(_) => return refused(400, "Send a valid removal request."),
            }
        };
        done.unwrap_or_else(|error| refused(503, &error.to_string()))
    }

    pub(super) async fn receive_computer_answer(&mut self, from: &str, value: &Value) {
        let Some(id) = value["id"].as_str() else {
            return;
        };
        let matches = self.forwarding.pending.get(id).is_some_and(|pending| {
            pending.position.primary == from
                && self.link.setup().is_ok_and(|setup| {
                    setup.role == Role::Member
                        && setup.position.primary == from
                        && pending.position == setup.position
                })
        });
        if matches && let Some(mut pending) = self.forwarding.pending.remove(id) {
            // (Not a later change of this computer's: its numbers began again, so this one is
            // the newer. It goes once more, numbered after them.)
            if value["last"].as_u64().is_some_and(|last| self.changes.go_on_from(last, lease::wall()))
                && let Ok(bytes) = random::<16>()
                && let Some(peer) = self.host(from)
            {
                let id = format!("wqa_{}", encode(&bytes));
                pending.outgoing.act.at = self.changes.number(lease::wall());
                pending.outgoing.act.id.clone_from(&id);
                self.send(&peer, pending.outgoing.envelope(from, &self.link)).await;
                self.forwarding.pending.insert(id, pending);
                return;
            }
            let status = value["status"]
                .as_u64()
                .and_then(|status| u16::try_from(status).ok());
            let answer = match status {
                Some(status @ (200 | 201 | 202 | 400 | 403 | 404 | 405 | 409 | 503)) => Response {
                    status,
                    value: value["value"].clone(),
                },
                _ => refused(503, NO_MAIN),
            };
            // COMPAT(2027-03-11): beta 107 and 0.8.0 answer unknown installer acts
            // with 404. Only this authenticated main in the same term may
            // trigger one retry using its approved-key, empty selection
            // format. A denial, timeout or cancellation never does.
            // Remove when all supported mains understand the new installer acts.
            if answer.status == 404 && pending.deadline > Instant::now() && !pending.reply.is_closed()
                && let Some(fallback) = pending.outgoing.act.legacy_rental(&pending.position, self)
                && let Some(peer) = self.host(from)
            {
                let id = fallback.act.id.clone();
                pending.outgoing = fallback;
                self.send(&peer, pending.outgoing.envelope(from, &self.link)).await;
                self.forwarding.pending.insert(id, pending);
                return;
            }
            if pending.outgoing.act.area == super::instructions::IMPORT
                && answer.status == 200
                && let Err(error) = self.instructions_brought(pending.outgoing.act.body["more"] == true).await
            {
                eprintln!("letting go of the instructions the setup has: {error}");
            }
            pending.finish(&self.files, answer);
        }
    }

    pub(super) async fn finish_add_request(&mut self, finished: Finished) {
        let Finished {
            destination,
            position,
            by,
            result,
        } = finished;
        let stable = self
            .link
            .setup()
            .is_ok_and(|setup| setup.role == Role::Primary && setup.position == position);
        let still_member = match &destination {
            Where::Peer { from, .. } => self.host(from).is_some(),
            Where::Local(_) => true,
        };
        let response = if !stable || !still_member {
            Ok(refused(409, CHANGED))
        } else if !by.current(&self.link) {
            Ok(refused(403, UNPAIRED))
        } else {
            match result {
                PreparedRequest::Checklist(value) => Ok(Response::ok(value)),
                PreparedRequest::Offer { invite, seed, approval } => {
                    let consent = seed.map_or(Consent::None, Consent::Selected);
                    self.issue_installer_offer(invite, consent, approval, by).await
                }
                PreparedRequest::Failed(answer) => Ok(answer),
            }
        };
        match destination {
            Where::Local(reply) => {
                let _ = reply.send(response);
            }
            Where::Peer { from, request } => {
                self.forwarding
                    .active
                    .remove(&(from.clone(), request.clone()));
                let response = response.unwrap_or_else(|error| refused(503, &error.to_string()));
                self.add_answer(&from, &request, response).await;
            }
        }
    }

    async fn add_answer(&self, from: &str, id: &str, answer: Response) {
        if let Some(peer) = self.host(from) {
            self.send(&peer, addition_reply(id, answer, lease::wall())).await;
        }
    }

    pub(super) async fn retry_computer_requests(&mut self) {
        let now = Instant::now();
        let due: Vec<_> = self
            .forwarding
            .pending
            .iter()
            .filter(|(_, pending)| pending.next <= now || pending.reply.is_closed())
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            let Some(mut pending) = self.forwarding.pending.remove(&id) else {
                continue;
            };
            let current = self.link.setup().is_ok_and(|setup| {
                setup.role == Role::Member && setup.position == pending.position
            });
            if pending.reply.is_closed() || pending.deadline <= now || !current {
                let answer = if current {
                    refused(503, NO_MAIN)
                } else {
                    refused(409, CHANGED)
                };
                pending.finish(&self.files, answer);
                continue;
            }
            if let Some(peer) = self.host(&pending.position.primary) {
                self.send(&peer, pending.outgoing.envelope(&pending.position.primary, &self.link))
                    .await;
            }
            let act = &pending.outgoing.act;
            if act.area == AREA && (act.item == "rentalOffer" || act.body["input"]["place"].is_string()) {
                pending.retry *= 2;
            }
            pending.next = (now + pending.retry).min(pending.deadline);
            self.forwarding.pending.insert(id, pending);
        }
    }
}

fn addition_reply(id: &str, answer: Response, at: u64) -> Value {
    json!({"acted": {"id": id, "status": answer.status, "value": answer.value}, "at": at})
}

#[test]
fn cancelling_a_rental_invitation_only_names_one_key() {
    use sha2::Digest;
    let at = 1798491600123;
    let position = Position {
        id: format!("set_{}", encode(&Sha256::digest(b"scope")[..16])),
        epoch: 42, primary: encode(&Sha256::digest(b"main")),
    };
    let key = encode(&Sha256::digest(b"guest"));
    let request = ComputerRequest::CancelRentalOffer { key: key.clone(), unbound: false };
    let id = format!("wqa_{}", encode(&Sha256::digest(b"request")[..16]));
    let sent = request.outgoing(at, id.clone(), &position, Submitter::Computer);
    let mail = sent.envelope(&position.primary, &crate::model::Link::default());
    let scope: Scope = serde_json::from_value(mail["act"]["body"].clone()).unwrap();
    assert!(matches!(sent.act.addition(&scope), Some(ComputerRequest::CancelRentalOffer { .. })));
    let size = |mut value: Value| {
        value["n"] = json!(1798491600123456_i64);
        kuvo_wire::mail::Envelope(value.as_object().unwrap().clone()).packed_frame_size().unwrap() + 17
    };
    let asked = size(mail);
    let answered = size(addition_reply(&id, Response::ok(json!({"cancelled":true})), at));
    let request = ComputerRequest::CancelRentalOffer { key, unbound: true };
    let sent = request.outgoing(at, id.clone(), &position, Submitter::Computer);
    let unbound = size(sent.envelope(&position.primary, &crate::model::Link::default()));
    assert!(unbound + answered < 600);
    println!("cancel invitation: {asked} or {unbound} + {answered} bytes");
    assert!(asked + answered < 600);
    let offer = ComputerRequest::RentalOffer {
        invite: encode(&Sha256::digest(b"token")), key: encode(&Sha256::digest(b"guest")),
        place: encode(&Sha256::digest(b"place")),
    };
    let sent = offer.outgoing(at, id, &position, Submitter::Computer);
    let mail = sent.envelope(&position.primary, &crate::model::Link::default());
    let scope: Scope = serde_json::from_value(mail["act"]["body"].clone()).unwrap();
    assert!(matches!(sent.act.addition(&scope), Some(ComputerRequest::RentalOffer { .. })));
    let offered = size(mail);
    println!("rental offer: {offered} bytes");
    assert!(offered < 540);
}

fn refused(status: u16, message: &str) -> Response {
    Response {
        status,
        value: json!({"message": message}),
    }
}

fn parse_change_act(value: &Value) -> Option<Act> {
    if value.get("action").is_some() {
        return None;
    }
    serde_json::from_value(value.clone()).ok()
}

#[tokio::test]
async fn a_rental_offer_backs_off_and_never_retries_a_refusal_as_an_ordinary_invite() {
    use super::replication::marketplace_replication_tests::pair;
    let root = tempfile::tempdir().unwrap();
    let (_, member) = pair(root.path()).await;
    let (mut holder, task) = member.owner(None).unwrap();
    let main = holder.link.setup().unwrap().position.primary.clone();
    for status in [403, 409, 503, 404] {
        let (reply, answer) = oneshot::channel();
        let key = encode(&random::<32>().unwrap());
        let invite = encode(&random::<32>().unwrap());
        let place = encode(&random::<32>().unwrap());
        let request = ComputerRequest::RentalOffer { invite: invite.clone(), key: key.clone(), place: place.clone() };
        holder.begin_computer_request(request, Submitter::Computer, reply).await.unwrap();
        let id = holder.forwarding.pending.keys().next().unwrap().clone();
        holder.forwarding.pending.get_mut(&id).unwrap().next = Instant::now();
        holder.retry_computer_requests().await;
        assert!(holder.forwarding.pending[&id].next > Instant::now() + RETRY);
        holder.receive_computer_answer(&main, &json!({"id":id,"status":status})).await;
        if status == 404 {
            let fallback = holder.forwarding.pending.values().next().unwrap();
            let act = &fallback.outgoing.act;
            assert_ne!(act.id,id);
            assert_eq!(act.item,"code");
            assert_eq!(act.body["input"]["approved"],key);
            assert_eq!(act.body["input"]["credentials"],json!([]));
            assert_eq!(act.body["input"]["invite"],invite);
            let mut mail = fallback.outgoing.envelope(&main, &holder.link);
            mail["n"] = json!(1798491600123456_i64);
            let bytes = kuvo_wire::mail::Envelope(mail.as_object().unwrap().clone()).packed_frame_size().unwrap() + 17;
            println!("earlier rental offer {bytes} bytes");
            assert!(bytes < 560);
            // Upgrading the main in flight must preserve its place checks.
            let scope = serde_json::from_value(act.body.clone()).unwrap();
            assert!(matches!(act.addition(&scope), Some(ComputerRequest::RentalOffer { place: p, .. }) if p == place));
            let failed = json!({"id":act.id,"status":404});
            holder.receive_computer_answer(&main, &failed).await;
        }
        assert!(holder.forwarding.pending.is_empty());
        assert_eq!(answer.await.unwrap().unwrap().status,status);
    }
    task.abort();
}
