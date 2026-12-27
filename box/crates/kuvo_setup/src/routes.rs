mod record_edits;
mod released_rename;
pub(crate) use released_rename::given_name;

pub use record_edits::{RecordEditAnswer, RecordEditCall, RecordEditFuture, RecordEdits};

use std::{io, sync::Arc};

use http::StatusCode;
use kuvo_protocol::{
    JsonStatus, Route, RouteSpec,
    routes::*,
    shape::{Primitive, Shape},
};
use kuvo_server::{
    Access, Caller, JsonLine, LocalOrigin, Refusal, Registry, RouteReply, Transport,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};

use crate::{
    Error, SetupHandle,
    actor::{Command, PersonalityProblem, Request, Response, Unlink, View, computer_requests::{ComputerRequest, OVER_SSH}},
    edits::Submitter,
    preferences::PersonalityChange,
    seed::source::Selection,
};

/// What the main computer made of a change to the setup's settings sent from another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    Kept,
    /// Some of it was changed meanwhile, so nothing of this was.
    Changed,
    /// Its Kuvo doesn't know the setting yet.
    Older,
    /// It can't be reached: nothing changed.
    Away,
    /// It didn't say in time.
    Unanswered,
}

const NO_ANSWER: &str = "This computer can't reach your main computer.";
/// How often Add a Computer, open on a member, asks the main computer whether it can add one.
const ASK_MAIN_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// Add a Computer's page, by why this computer can't add another (null: it can).
pub(crate) fn add_page(why: Value) -> Value {
    let mut page = json!({"can": why.is_null(), "hosts": [], "tries": []});
    if !why.is_null() {
        page["why"] = why;
    }
    page
}

impl SetupHandle {
    /// Whether this computer can add another, as the main computer says it.
    async fn read_add_page(&self) -> Value {
        let asked = Command::ComputerViaMain(ComputerRequest::AddPage, Submitter::Computer);
        match self.request_command(asked).await {
            Ok(answer) if answer.value["can"] == true => add_page(Value::Null),
            Ok(answer) => {
                let why = ["why", "message"].iter().find_map(|name| answer.value[*name].as_str());
                add_page(json!(why.unwrap_or(NO_ANSWER)))
            }
            Err(_) => add_page(json!(NO_ANSWER)),
        }
    }

    pub fn register(&self, routes: &mut Registry) {
        self.register_enrollment(routes);
        self.register_management(routes, None);
    }

    pub fn register_management(
        &self,
        routes: &mut Registry,
        records: Option<Arc<dyn RecordEdits>>,
    ) {
        let setup = self.clone();
        routes.register::<get_kuvo_setup::Spec, _, _>(Access::Any, move |_| {
            let answer = typed::<get_kuvo_setup::Spec, 200>(setup.views.borrow().setup.clone());
            std::future::ready(answer)
        });

        let setup = self.clone();
        routes.register::<get_kuvo_setup_events::Spec, _, _>(Access::Any, move |_| {
            std::future::ready(Ok(events(setup.views.clone(), |view| {
                Some(view.setup.clone())
            })))
        });

        let setup = self.clone();
        routes.register::<post_kuvo_setup_welcomed::Spec, _, _>(Access::Any, move |call| {
            let setup = setup.clone();
            async move {
                let given: Welcome = read(&call.request.body).map_err(|_| {
                    Refusal::new(
                        StatusCode::BAD_REQUEST,
                        "Say whether the first run is done, as welcomed (true or false).",
                    )
                })?;
                respond(setup.request(Command::Welcome(given.welcomed)).await?)
            }
        });

        let setup = self.clone();
        routes.register::<post_kuvo_setup_judge::Spec, _, _>(Access::Any, move |call| {
            let setup = setup.clone();
            async move {
                let body =
                    serde_json::from_slice::<Value>(&call.request.body).unwrap_or(Value::Null);
                let probe = body["probe"]
                    .as_str()
                    .filter(|text| text.encode_utf16().count() <= 200_000)
                    .ok_or_else(|| {
                        Refusal::new(
                            StatusCode::BAD_REQUEST,
                            "Send what the probe printed, as probe.",
                        )
                    })?;
                let verdict = crate::discovery::judge(probe, &setup.views.borrow().setup).map_err(
                    |message| {
                        Refusal::json(
                            StatusCode::CONFLICT,
                            json!({"code": "unsupportedFormatVersion", "message": message}),
                        )
                    },
                )?;
                typed::<post_kuvo_setup_judge::Spec, 200>(json!(verdict))
            }
        });

        let setup = self.clone();
        routes.register::<post_kuvo_setup_attached::Spec, _, _>(Access::Local, move |call| {
            let setup = setup.clone();
            async move {
                if matches!(
                    call.request.caller,
                    Caller::Local(Transport::Http {
                        origin: LocalOrigin::Direct,
                        ..
                    })
                ) {
                    return Err(Refusal::new(
                        StatusCode::FORBIDDEN,
                        "Only Kuvo on this computer says it attached.",
                    ));
                }
                respond(setup.request(Command::Attached).await?)
            }
        });

        let setup = self.clone();
        routes.register::<post_kuvo_setup_handover::Spec, _, _>(
            Access::DesktopOrPaired,
            move |call| {
                let setup = setup.clone();
                async move {
                    let given = read::<Handover>(&call.request.body)
                        .ok()
                        .filter(|given| {
                            kuvo_wire::keys::decode_exact::<32>(&given.primary).is_some()
                        })
                        .ok_or_else(|| {
                            Refusal::new(
                                StatusCode::BAD_REQUEST,
                                "Choose a computer by its key as the main computer.",
                            )
                        })?;
                    let submitter = match &call.request.caller {
                        Caller::Local(Transport::Ssh { .. }) => Submitter::Computer,
                        caller => submitter(caller)?,
                    };
                    let answer = setup
                        .request(Command::Handover {
                            primary: given.primary,
                            epoch: given.epoch,
                            submitter,
                            unlink: given
                                .unlink
                                .filter(Value::is_object)
                                .map(|unlink| unlink["wipe"] == true),
                        })
                        .await?;
                    if answer.status == 202 {
                        typed::<post_kuvo_setup_handover::Spec, 202>(answer.value)
                    } else {
                        respond(answer)
                    }
                }
            },
        );

        let setup = self.clone();
        routes.register::<SaveLocal, _, _>(Access::Internal, move |call| {
            let setup = setup.clone();
            async move {
                let body = call.body;
                if body.kind != crate::SharedKind::SetupUsageDisplay {
                    return Err(Refusal::json(StatusCode::BAD_REQUEST, json!({})));
                }
                respond(
                    setup
                        .request(Command::Usage {
                            id: body.id,
                            epoch: body.epoch,
                            sequence: body.sequence,
                            operation: body.operation,
                            value: body.value,
                        })
                        .await?,
                )
            }
        });
        let setup = self.clone();
        routes.register::<PersonalityExchange, _, _>(Access::Internal, move |call| {
            let setup = setup.clone();
            async move {
                setup.require_primary("personalities")?;
                respond(
                    setup
                        .request(Command::Personalities(PersonalityChange::Exchange(call.body)))
                        .await?,
                )
            }
        });
        self.register_computer_edits(routes, records);
        self.register_personalities(routes);
    }

    pub fn register_add_page(&self, routes: &mut Registry) {
        // COMPAT(2027-03-11): An app opened before its Kuvo updated can still ask to add one over SSH.
        routes.retire(
            |path| path == "kuvo/computers/add" || path.starts_with("kuvo/computers/add/add_"),
            OVER_SSH,
        );
        let setup = self.clone();
        routes.register::<get_kuvo_computers_add::Spec, _, _>(Access::Any, move |_| {
            let setup = setup.clone();
            async move { typed::<get_kuvo_computers_add::Spec, 200>(setup.read_add_page().await) }
        });
        let setup = self.clone();
        routes.register::<get_kuvo_computers_add_events::Spec, _, _>(Access::Any, move |_| {
            let setup = setup.clone();
            async move {
                let mut views = setup.views.clone();
                Ok(RouteReply::ndjson::<200>(async_stream::stream! {
                    let mut before = Value::Null;
                    loop {
                        let next = setup.read_add_page().await;
                        if next != before {
                            before = next.clone();
                            yield serde_json::from_value(next)
                                .map_err(std::io::Error::other)
                                .and_then(JsonLine::<get_kuvo_computers_add_events::Spec, 200>::new);
                        }
                        let member = views.borrow().setup["you"]["role"] == "member";
                        tokio::select! {
                            result = views.changed() => if result.is_err() { break; },
                            () = tokio::time::sleep(ASK_MAIN_EVERY), if member => {},
                        }
                    }
                }))
            }
        });
    }

    /// These routes use the setup actor alone, so they can be registered before peers start.
    pub fn register_enrollment(&self, routes: &mut Registry) {
        let setup = self.clone();
        routes.register::<get_kuvo_computers_add_credentials::Spec, _, _>(
            Access::DesktopOrPaired,
            move |call| {
                let setup = setup.clone();
                async move {
                    let by = submitter(&call.request.caller)?;
                    let answer = setup
                        .request(Command::ComputerViaMain(
                            ComputerRequest::Checklist,
                            by,
                        ))
                        .await?;
                    if answer.status == 200 {
                        typed::<get_kuvo_computers_add_credentials::Spec, 200>(answer.value)
                    } else {
                        Err(response_refusal(answer))
                    }
                }
            },
        );
        let setup = self.clone();
        routes.register::<post_kuvo_computers_join::Spec, _, _>(Access::LocalApp, move |call| {
            let setup = setup.clone();
            async move {
                let action = read(&call.request.body)?;
                let reply = setup.request(Command::JoinDesktop(action)).await?;
                typed::<post_kuvo_computers_join::Spec, 200>(reply.value)
            }
        });
        let setup = self.clone();
        let offers = crate::installer::short::Offers::default();
        let active = offers.clone();
        routes.register::<post_kuvo_computers_add_pairing::Spec, _, _>(
            Access::Desktop,
            move |call| {
                let setup = setup.clone();
                let active = active.clone();
                async move {
                    let input = read(&call.request.body)?;
                    let by = submitter(&call.request.caller)?;
                    let answer = active
                        .answer(&input, &setup, by)
                        .await
                        .map_err(code_refused)?;
                    if answer.status == 200 {
                        typed::<post_kuvo_computers_add_pairing::Spec, 200>(answer.value)
                    } else {
                        Err(response_refusal(answer))
                    }
                }
            },
        );
        let setup = self.clone();
        routes.register::<post_kuvo_computers_add_code::Spec, _, _>(
            Access::Desktop,
            move |call| {
                let setup = setup.clone();
                let offers = offers.clone();
                async move {
                    let by = submitter(&call.request.caller)?;
                    let mut input = serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
                    let credentials = input.as_object_mut().and_then(|map| map.shift_remove("credentials"));
                    let selection = Selection::read(credentials).ok_or_else(|| {
                        Refusal::new(
                            StatusCode::BAD_REQUEST,
                            "Choose sign-ins and keys by their checklist IDs.",
                        )
                    })?;
                    let answer = setup
                        .installer_on_main(selection.clone(), None, by.clone())
                        .await
                        .map_err(refusal)?;
                    if answer.status == 201 {
                        #[cfg(debug_assertions)]
                        if input["short"] != true && answer.value["code"].as_str().is_some_and(crate::installer::fixture_invitation) {
                            return typed::<post_kuvo_computers_add_code::Spec, 201>(answer.value);
                        }
                        let value = offers.start(&answer.value, selection, setup.config_receipt_scope(), by)
                            .await
                            .map_err(code_refused)?;
                        typed::<post_kuvo_computers_add_code::Spec, 201>(value)
                    } else {
                        Err(response_refusal(answer))
                    }
                }
            },
        );
        let setup = self.clone();
        routes.register::<InstallerRecovery, _, _>(Access::Any, move |call| {
            let setup = setup.clone();
            async move {
                if !matches!(
                    call.request.caller,
                    Caller::Local(Transport::Http {
                        origin: LocalOrigin::App | LocalOrigin::Mac,
                        ..
                    })
                ) {
                    return Err(Refusal::new(
                        StatusCode::FORBIDDEN,
                        "Apply the receipt directly on the setup’s main computer.",
                    ));
                }
                let given =
                    serde_json::from_slice::<Value>(&call.request.body).unwrap_or(Value::Null);
                let receipt = given["receipt"].as_str().ok_or_else(|| {
                    Refusal::new(
                        StatusCode::BAD_REQUEST,
                        "Enter an installer cancellation receipt.",
                    )
                })?;
                let receipt = crate::installer::Cancellation::read(receipt)
                    .map_err(|error| Refusal::new(StatusCode::CONFLICT, error.to_string()))?;
                respond(
                    setup
                        .request(Command::InstallerCancellation(receipt))
                        .await?,
                )
            }
        });
    }

    fn register_computer_edits(&self, routes: &mut Registry, records: Option<Arc<dyn RecordEdits>>) {
        let setup = self.clone();
        let released = records.clone();
        routes.register::<patch_kuvo_computers_key::Spec, _, _>(
            Access::DesktopOrPaired,
            move |call| {
                let setup = setup.clone();
                let released = released.clone();
                async move {
                    let by = submitter(&call.request.caller)?;
                    let key = call.param("key").unwrap_or_default().to_owned();
                    let name = serde_json::from_slice::<Value>(&call.request.body)
                        .ok()
                        .and_then(|body| body["name"].as_str().map(ToOwned::to_owned))
                        .unwrap_or_default();
                    if let Some(answer) = setup
                        .released_rename(&key, &name, &call.request.caller, released.as_ref())
                        .await?
                    {
                        return respond(answer);
                    }
                    // (On a member, the main computer, which keeps the names, renames it.)
                    let answer = setup
                        .request(Command::ComputerViaMain(
                            ComputerRequest::Rename { key, name },
                            by,
                        ))
                        .await?;
                    if answer.status == 200 {
                        typed::<patch_kuvo_computers_key::Spec, 200>(answer.value)
                    } else {
                        respond(answer)
                    }
                }
            },
        );
        self.register_unlink::<delete_kuvo_computers_key::Spec>(routes, None);
        self.register_unlink::<post_kuvo_computers_key_unlink::Spec>(routes, Some(false));
        self.register_unlink::<post_kuvo_computers_key_unlink_and_wipe::Spec>(routes, Some(true));
        self.register_edits(routes, records);
    }

    fn register_unlink<R>(&self, routes: &mut Registry, wipe: Option<bool>)
    where
        R: RouteSpec<Body = ()> + JsonStatus<200> + Send + Sync + 'static,
        <R as JsonStatus<200>>::Body: serde::de::DeserializeOwned,
    {
        let setup = self.clone();
        routes.register::<R, _, _>(Access::DesktopOrPaired, move |call| {
            let setup = setup.clone();
            async move {
                let by = submitter(&call.request.caller)?;
                let key = call.param("key").unwrap_or_default().to_owned();
                if let Some(removed) = setup.leave_legacy(&key).await? {
                    return typed::<R, 200>(removed);
                }
                let body = &call.request.body;
                let mut request = if body.is_empty() {
                    Unlink::default()
                } else {
                    serde_json::from_slice::<Option<Unlink>>(body)
                        .map_err(|_| {
                            Refusal::new(StatusCode::BAD_REQUEST, "Send a valid removal request.")
                        })?
                        .unwrap_or_default()
                };
                if !request.valid() {
                    return Err(Refusal::new(
                        StatusCode::BAD_REQUEST,
                        "Send a valid removal request.",
                    ));
                }
                if kuvo_wire::keys::decode_exact::<32>(&key).is_none() {
                    return Err(Refusal::new(
                        StatusCode::NOT_FOUND,
                        "That isn’t one of your computers.",
                    ));
                }
                if request.requires_local_app()
                    && (wipe != Some(true) || !matches!(&by, Submitter::Computer))
                {
                    return Err(Refusal::new(StatusCode::FORBIDDEN, Unlink::LOCAL_APP_ONLY));
                }
                request.on_route(wipe);
                if let Some(answer) = setup.unlink_main(&key, &request, by.clone()).await? {
                    return respond(answer);
                }
                respond(
                    setup
                        .request(Command::ComputerViaMain(
                            ComputerRequest::Unlink { key, request },
                            by,
                        ))
                        .await?,
                )
            }
        });
    }

    /// COMPAT(2027-03-11): A released beta.1 Mac let go of here: it never updates to leave by itself. Its list goes
    /// with it; a signed Mac and one in a setup keep the setup's removal.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    async fn leave_legacy(&self, key: &str) -> Result<Option<Value>, Refusal> {
        let (Some(devices), Some(mac)) = (&self.legacy, kuvo_wire::keys::decode_exact::<32>(key)) else {
            return Ok(None);
        };
        if !devices.legacy_roster().macs.contains(&mac) {
            return Ok(None);
        }
        let left = devices
            .leave_legacy(mac)
            .await
            .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        Ok(left.then(|| json!({"removal": {"operation": format!("leave-{}", &key[..12]), "accessRemoved": true, "state": "unlinked"}})))
    }

    /// COMPAT(2027-03-11): Save the usage settings through the same main-computer authority as the legacy bridge.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub async fn save_usage(
        &self,
        id: String,
        epoch: u64,
        sequence: u64,
        value: Value,
    ) -> Result<Value, Refusal> {
        let answer = self
            .request(Command::Usage {
                id,
                epoch,
                sequence,
                operation: None,
                value,
            })
            .await?;
        if answer.status == 200 {
            Ok(answer.value)
        } else {
            Err(response_refusal(answer))
        }
    }

    /// Changes one unit of the setup's display settings (`setupUsageDisplay`) from this
    /// computer, through the setup's edits: the main computer accepts it at once; a member's waits
    /// in its outbox until the main computer does (`202`, pending).
    pub async fn edit_usage_unit(
        &self,
        unit: &str,
        value: Value,
        based: Option<crate::UsageSetup>,
    ) -> Result<(u16, Value), Refusal> {
        let operation = crate::choices::operation().map_err(refusal)?;
        self.edit_fields(crate::SharedKind::SetupUsageDisplay, serde_json::Map::from_iter([(unit.to_owned(), value)]), based, operation, |_| true).await
    }

    /// Changes these units of the setup's display settings from a member, all or none, and says what
    /// the main computer made of it: one edit goes to it and one receipt comes back. Where that one
    /// can't be reached, or doesn't answer in `within`, the edit is taken back, so it's never made
    /// later unseen; with `later` it's kept, and made once the main computer has it.
    pub async fn settle_usage_units(
        &self,
        units: serde_json::Map<String, Value>,
        based: crate::UsageSetup,
        within: std::time::Duration,
        later: bool,
    ) -> Result<Settled, Refusal> {
        if !later && self.main_away() {
            return Ok(Settled::Away);
        }
        let operation = crate::choices::operation().map_err(refusal)?;
        let filed = crate::edits::filed_as(&based.id, &operation);
        self.edit_fields(crate::SharedKind::SetupUsageDisplay, units, Some(based), operation, |_| true).await?;
        let settled = tokio::select! {
            answer = self.request(Command::AwaitEdit(filed.clone())) => Some(answer?),
            () = tokio::time::sleep(within) => None,
            () = self.main_goes_away(), if !later => None,
        };
        let settled = match settled {
            None if later => return Ok(Settled::Unanswered),
            None => self.request(Command::WithdrawEdit(filed)).await?,
            Some(answer) => answer,
        };
        if settled.value["withdrawn"] == true {
            return Ok(if self.main_away() { Settled::Away } else { Settled::Unanswered });
        }
        match settled.value["status"].as_str() {
            Some("committed") => Ok(Settled::Kept),
            Some("refresh" | "choice") => Ok(Settled::Changed),
            Some("interrupted") if settled.value["message"] == crate::edits::NOT_EDITABLE => Ok(Settled::Older),
            _ => Err(response_refusal(settled)),
        }
    }

    /// The setup's main computer by name, for people.
    pub fn main_name(&self) -> String {
        let view = self.views.borrow();
        let primary = view.manage.setup.as_ref().map(|facts| facts.primary.as_str());
        view.setup["computers"].as_array().into_iter().flatten()
            .find(|computer| computer["key"].as_str().is_some_and(|key| Some(key) == primary))
            .and_then(|computer| computer["name"].as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("Your main computer")
            .to_owned()
    }

    fn main_key(&self) -> Option<[u8; 32]> {
        self.views.borrow().manage.setup.as_ref().and_then(|facts| kuvo_wire::keys::decode_exact::<32>(&facts.primary))
    }

    fn main_away(&self) -> bool {
        self.main_key().zip(self.heard.get()).is_some_and(|(key, peers)| peers.view().away(&key))
    }

    async fn main_goes_away(&self) {
        if let Some(mut peers) = self.heard.get().cloned() {
            loop {
                if self.main_away() {
                    return;
                }
                if peers.changed().await.is_err() {
                    break;
                }
            }
        }
        std::future::pending().await
    }

    /// Makes one choice for every computer (`choices`), from this one, as `operation`
    /// (`choices::operation`). `202`: kept here until the main computer has it. `over`: the copy of
    /// the setup it was decided on, refused (`409`) where that choice is another by now.
    pub async fn choose(&self, key: &str, value: Value, operation: String, over: Option<&crate::choices::SetupChoices>) -> Result<(u16, Value), Refusal> {
        let by = self.choices().map(|choices| choices.own).unwrap_or_default();
        let choice = crate::choices::made(value, &by, jiff::Timestamp::now().as_millisecond());
        let same = |now: &Value| over.is_none_or(|over| {
            let made = over.made.get(key).map(|made| (made.by.as_str(), made.at));
            made == now[key]["by"].as_str().zip(now[key]["at"].as_i64())
        });
        self.edit_fields(crate::SharedKind::SetupChoices, serde_json::Map::from_iter([(key.to_owned(), choice)]), None, operation, same).await
    }

    /// How `operation`, a choice made here, stands (`pending`, `committed`, …); none where there's no
    /// such edit.
    pub async fn edit_status(&self, operation: &str) -> Result<Option<String>, Refusal> {
        // COMPAT(2027-06-24): An earlier Kuvo noted what the edit is filed as. Goes when none updates from before `setupChoices`' own names.
        let filed = match crate::model::safe_token(operation, 43, 43) {
            true => operation.to_owned(),
            false => crate::edits::filed_as(&self.choices().map(|choices| choices.setup).unwrap_or_default(), operation),
        };
        let answer = self.request(Command::EditReceipt(filed)).await?;
        Ok(answer.value["receipt"]["status"].as_str().map(str::to_owned))
    }

    async fn edit_fields(
        &self,
        kind: crate::SharedKind,
        fields: serde_json::Map<String, Value>,
        based: Option<crate::UsageSetup>,
        operation: String,
        fits: impl Fn(&Value) -> bool,
    ) -> Result<(u16, Value), Refusal> {
        let view = self.request(Command::ReadEdit(crate::edits::Target { kind }, based)).await?;
        if view.status != 200 {
            return Err(response_refusal(view));
        }
        // (The edit is made over the very revision looked at here.)
        if !fits(&view.value["fields"]) {
            return Err(Refusal::new(StatusCode::CONFLICT, "It was changed just now. Try again."));
        }
        let edit = crate::edits::Edit::read(json!({
            "ref": {"kind": kind}, "operation": operation,
            "baseRevision": view.value["revision"], "fields": fields,
        }))
        .map_err(refusal)?;
        let answer = self.request(Command::SubmitEdit(edit, crate::edits::Submitter::Computer)).await?;
        match answer.status {
            200 | 202 => Ok((answer.status, answer.value)),
            _ => Err(response_refusal(answer)),
        }
    }

    pub(crate) async fn request(&self, command: Command) -> Result<Response, Refusal> {
        self.request_command(command).await.map_err(refusal)
    }

    pub(crate) async fn request_command(&self, command: Command) -> Result<Response, Error> {
        self.ask(command, || Error::SetupUnavailable).await
    }

    /// Asks the setup's owner. An answer lost to the owner's restart says to try again;
    /// otherwise the owner is gone and `gone` says why.
    pub(crate) async fn ask(
        &self,
        command: Command,
        gone: impl Fn() -> Error,
    ) -> Result<Response, Error> {
        let before = self.restarts.count();
        let lost = || {
            if self.restarts.since(before) {
                Error::Restarted
            } else {
                gone()
            }
        };
        let (reply, result) = oneshot::channel();
        self.inbox
            .send(Request { command, reply })
            .await
            .map_err(|_| lost())?;
        result.await.map_err(|_| lost())?
    }

    fn register_personalities(&self, routes: &mut Registry) {
        let setup = self.clone();
        routes.register::<get_kuvo_personalities::Spec, _, _>(Access::Any, move |_| {
            std::future::ready(setup.personality_document().and_then(|document| {
                typed::<get_kuvo_personalities::Spec, 200>(json!({
                    "personalities": document["personalities"],
                }))
            }))
        });

        let setup = self.clone();
        routes.register::<get_kuvo_personalities_events::Spec, _, _>(Access::Any, move |_| {
            std::future::ready(setup.personality_document().map(|_| {
                events(setup.views.clone(), |view| {
                    view.personalities
                        .as_ref()
                        .ok()
                        .map(|document| json!({"personalities": document["personalities"]}))
                })
            }))
        });

        let setup = self.clone();
        routes.register::<get_kuvo_personalities_document::Spec, _, _>(Access::Any, move |call| {
            std::future::ready(personality_app(&call.request.caller).and_then(|()| {
                setup
                    .personality_document()
                    .and_then(typed::<get_kuvo_personalities_document::Spec, 200>)
            }))
        });

        let setup = self.clone();
        routes.register::<post_kuvo_personalities::Spec, _, _>(Access::Any, move |call| {
            let setup = setup.clone();
            async move {
                setup.require_primary("personalities")?;
                let body = read(&call.request.body)?;
                respond(
                    setup
                        .request(Command::Personalities(PersonalityChange::Create(body)))
                        .await?,
                )
            }
        });

        let setup = self.clone();
        routes.register::<post_kuvo_personalities_take::Spec, _, _>(Access::Any, move |call| {
            let setup = setup.clone();
            async move {
                personality_app(&call.request.caller)?;
                setup.require_primary("personalities")?;
                let body: Value = read(&call.request.body)?;
                respond(
                    setup
                        .request(Command::Personalities(PersonalityChange::Merge(
                            body["document"].clone(),
                        )))
                        .await?,
                )
            }
        });

        let setup = self.clone();
        routes.register::<patch_kuvo_personalities_id::Spec, _, _>(Access::Any, move |call| {
            let setup = setup.clone();
            async move {
                setup.require_primary("personalities")?;
                let id = decoded_id(call.param("id"))?;
                let body = read(&call.request.body)?;
                respond(
                    setup
                        .request(Command::Personalities(PersonalityChange::Patch(id, body)))
                        .await?,
                )
            }
        });

        let setup = self.clone();
        routes.register::<delete_kuvo_personalities_id::Spec, _, _>(Access::Any, move |call| {
            let setup = setup.clone();
            async move {
                setup.require_primary("personalities")?;
                let id = decoded_id(call.param("id"))?;
                respond(
                    setup
                        .request(Command::Personalities(PersonalityChange::Delete(id)))
                        .await?,
                )
            }
        });
    }

    fn personality_document(&self) -> Result<Value, Refusal> {
        self.views
            .borrow()
            .personalities
            .clone()
            .map_err(|problem| match problem {
                PersonalityProblem::Version(version) => refusal(Error::PersonalityVersion(version)),
                PersonalityProblem::Unreadable => refusal(Error::Invalid("saved personality library")),
            })
    }

    /// The clock page is setup-owned; the settings framework serves it with other pages.
    pub fn clock_page(&self) -> Value {
        self.views.borrow().clock.clone()
    }

    pub async fn change_clock(&self, zone: String, revision: String) -> Result<Value, Refusal> {
        let answer = self
            .request(Command::Zone {
                zone,
                revision: Some(revision),
            })
            .await?;
        if answer.status == 200 {
            Ok(answer.value)
        } else {
            Err(response_refusal(answer))
        }
    }

    fn require_primary(&self, setting: &str) -> Result<(), Refusal> {
        if self.views.borrow().setup["you"]["role"] == "member" {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                format!("Change your setup's {setting} on its main computer."),
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Welcome {
    welcomed: bool,
}

#[derive(Deserialize)]
struct Handover {
    primary: String,
    epoch: Option<u64>,
    unlink: Option<Value>,
}

/// The holder's local save lane is internal and does not appear in the public route export.
struct SaveLocal;
impl RouteSpec for SaveLocal {
    type Body = Usage;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(32 * 1024),
        paths: &[],
        method: "POST",
        path: "kuvo/setup/save-local",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for SaveLocal {
    type Body = crate::Receipt;
}

/// COMPAT(2027-03-11): A released beta.1 Mac's `box personalities` over SSH; internal, not in the public export.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
pub const PERSONALITY_EXCHANGE: &str = "kuvo/personalities/exchange";
struct PersonalityExchange;
impl RouteSpec for PersonalityExchange {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(32 * 1024),
        paths: &[],
        method: "POST",
        path: PERSONALITY_EXCHANGE,
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for PersonalityExchange {
    type Body = Value;
}

struct InstallerRecovery;
impl RouteSpec for InstallerRecovery {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(32 * 1024),
        paths: &[],
        method: "POST",
        path: crate::installer::RECOVERY_ROUTE,
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for InstallerRecovery {
    type Body = Value;
}

#[derive(Deserialize)]
struct Usage {
    kind: crate::SharedKind,
    id: String,
    epoch: u64,
    sequence: u64,
    operation: Option<String>,
    value: Value,
}

fn personality_app(caller: &Caller) -> Result<(), Refusal> {
    if matches!(
        caller,
        Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            ..
        })
    ) {
        Ok(())
    } else {
        Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "Only Kuvo on this computer can do that.",
        ))
    }
}

/// Why a setup code couldn't be made or asked about. Not reaching the relay is told apart: a client
/// asks again by itself then.
fn code_refused(error: Error) -> Refusal {
    let status = if crate::installer::short::unreached(&error) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::CONFLICT
    };
    Refusal::new(status, error.to_string())
}

pub(crate) fn submitter(caller: &Caller) -> Result<Submitter, Refusal> {
    match caller {
        Caller::Local(Transport::Http {
            origin: LocalOrigin::App | LocalOrigin::Mac,
            ..
        }) => Ok(Submitter::Computer),
        Caller::Paired { pairing, .. } if pairing.is_current() => Ok(Submitter::Paired {
            key: kuvo_wire::keys::encode(&pairing.key),
            pairing: pairing.id.clone(),
        }),
        _ => Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "Open this from a paired Kuvo client.",
        )),
    }
}

fn read<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Refusal> {
    serde_json::from_slice(body)
        .map_err(|_| Refusal::new(StatusCode::BAD_REQUEST, "Send a valid request body."))
}

fn unavailable() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "This computer couldn't read its setup.",
    )
}

fn refusal(error: Error) -> Refusal {
    if matches!(error, Error::PersonalityVersion(_)) {
        return Refusal::json(
            StatusCode::CONFLICT,
            json!({
                "code": "unsupportedFormatVersion", "message": error.to_string(),
            }),
        );
    }
    let (status, message) = match error {
        Error::Conflict => (
            StatusCode::CONFLICT,
            "The setup changed before this could be saved.".into(),
        ),
        Error::Fenced | Error::Restarted => (StatusCode::SERVICE_UNAVAILABLE, error.to_string()),
        Error::Invalid("saved personality library") => (
            StatusCode::SERVICE_UNAVAILABLE,
            "This computer couldn't read its saved personalities.".into(),
        ),
        Error::Invalid("time zone") => (
            StatusCode::BAD_REQUEST,
            "This computer doesn't know that time zone.".into(),
        ),
        Error::Invalid(_) => (StatusCode::BAD_REQUEST, error.to_string()),
        Error::Capacity => (StatusCode::CONFLICT, error.to_string()),
        Error::SetupUnavailable => return unavailable(),
        _ => {
            eprintln!("setup route: {error}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "This computer couldn't save the setup change.".into(),
            )
        }
    };
    Refusal::new(status, message)
}

fn decoded_id(given: Option<&str>) -> Result<String, Refusal> {
    percent_encoding::percent_decode_str(given.unwrap_or_default())
        .decode_utf8()
        .map(|id| id.into_owned())
        .map_err(|_| Refusal::json(StatusCode::NOT_FOUND, json!({})))
}

pub(crate) fn typed<R, const STATUS: u16>(value: Value) -> Result<RouteReply<R>, Refusal>
where
    R: JsonStatus<STATUS>,
    <R as JsonStatus<STATUS>>::Body: serde::de::DeserializeOwned,
{
    let mut value = value;
    let mut fields = Vec::new();
    if value.get("proof").is_some()
        && R::ROUTE.path != SaveLocal::ROUTE.path
        && let Some(value) = value.as_object_mut()
    {
        for name in ["setup", "epoch", "operation", "proof", "status"] {
            if let Some(field) = value.shift_remove(name) {
                fields.push((name, field));
            }
        }
    }
    let body = serde_json::from_value(value).map_err(|error| {
        eprintln!("encoding setup route: {error}");
        Refusal::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "This computer couldn't describe its setup.",
        )
    })?;
    RouteReply::json_with::<STATUS>(body, fields).map_err(|_| unavailable())
}

fn respond<R>(response: Response) -> Result<RouteReply<R>, Refusal>
where
    R: JsonStatus<200>,
    <R as JsonStatus<200>>::Body: serde::de::DeserializeOwned,
{
    if response.status == 200 {
        typed::<R, 200>(response.value)
    } else {
        Err(response_refusal(response))
    }
}

pub(crate) fn response_refusal(response: Response) -> Refusal {
    Refusal::json(
        StatusCode::from_u16(response.status).expect("setup response status"),
        response.value,
    )
}

fn events<R>(
    mut views: watch::Receiver<View>,
    project: impl Fn(&View) -> Option<Value> + Send + 'static,
) -> RouteReply<R>
where
    R: JsonStatus<200>,
    <R as JsonStatus<200>>::Body: serde::de::DeserializeOwned,
{
    RouteReply::ndjson::<200>(async_stream::stream! {
        let mut previous = None;
        loop {
            let value = project(&views.borrow_and_update());
            if let Some(value) = value && previous.as_ref() != Some(&value) {
                let line = serde_json::from_value(value.clone()).map_err(io::Error::other).and_then(JsonLine::<R, 200>::new);
                previous = Some(value);
                yield line;
            }
            if views.changed().await.is_err() {
                break;
            }
        }
    })
}
