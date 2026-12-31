use kuvo_os::timer_fires::{self, Timer};
use std::{collections::HashMap, time::Duration};

use kuvo_peers::{
    relay,
    session::{BoxHello, ComputerKind as PeerKind},
};
use kuvo_store::{home::Home, layout, locks::OwnedLock};
use kuvo_wire::{
    documents::{self, Document, Envelope, Kind, Part, Parts},
    keys::{Host, address_of, encode},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Applicant, CLAIM_LIFETIME, Cancellation, Code, credentials, hash};
use crate::{
    Error,
    actor::{
        bootstrap, new_setup, project_membership, remember_link_key, validate_disk,
        write_link,
    },
    document, lease,
    model::{
        ComputerKind, Entry, Identity, Link, Membership, Position, Role, SharedKind, safe_token,
        validate_position,
    },
    random,
    storage::Files,
    wipe,
};
mod checks;
pub(crate) mod desktop;
pub(super) use checks::*;

const KIND: ComputerKind = ComputerKind::Machine;
const NO_CODE: &str = "Enter the installer code shown on your device.";
const EXPIRED: &str = "This installer code has expired. Get a new code from your setup.";
const RETRY: &str = "Your main computer didn't finish adding this computer. Check that it’s online and look in Computers to see whether this computer joined.";
const OFFLINE: &str =
    "Couldn't connect to your setup's relay. Check your connection and look in Computers to see whether this computer joined.";
const IN_USE: &str =
    "This computer is still finishing a setup change. Finish unlinking it before adding it here.";

#[derive(Debug, Serialize)]
pub struct Joined {
    pub setup: String,
    pub primary: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalClaim {
    setup: String,
    invite: String,
    until: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery: Option<Recovery>,
    /// Only the rental installer. No plaintext copy goes into setup.db.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sealed_recovery: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    adopted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    activation_pending: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    portable_activation: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cancel_pending: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    credentials_pending: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    credentials_ack_pending: bool,
    #[serde(default, flatten)]
    extra: serde_json::Map<String, Value>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Recovery {
    key: String,
    secret: String,
}

impl LocalClaim {
    /// Seal before the first write. A replacement invitation changes the
    /// claim id alone, never the identity or the commitment already signed
    /// by the setup. Ordinary desktop cancellation receipts are unchanged.
    fn seal_rental(&mut self, own: &Identity) -> Result<(), Error> {
        if let Some(recovery) = self.recovery.take() {
            if recovery.key != own.public { return Err(Error::Conflict); }
            self.sealed_recovery = Some(credentials::seal(
                recovery.secret.as_bytes(), &own.key, &format!("rental:{}", self.setup),
            )?);
        }
        Ok(())
    }

    fn commitment(&self, own: &Identity) -> Result<Option<String>, Error> {
        if let Some(sealed) = &self.sealed_recovery {
            let secret = credentials::open(sealed, &own.key, &format!("rental:{}", self.setup))
                .and_then(|bytes| String::from_utf8(bytes).ok()).ok_or(Error::Invalid("rental recovery"))?;
            return Ok(Some(hash(&secret)));
        }
        Ok(self.recovery.as_ref().map(|recovery| hash(&recovery.secret)))
    }

    fn cancellation(&self) -> Option<Cancellation> {
        let recovery = self.recovery.as_ref().filter(|_| !self.adopted)?;
        Some(Cancellation {
            setup: self.setup.clone(),
            invite: self.invite.clone(),
            key: recovery.key.clone(),
            secret: recovery.secret.clone(),
        })
    }
}

pub fn cancellation_receipts(home: &Home) -> Result<Vec<String>, Error> {
    let files = Files::new(home.root().to_owned());
    let previous: Option<Value> = files.link()?;
    let Some(value) = previous.clone() else {
        return Err(refused(
            "This computer has no installer cancellation receipt.",
        ));
    };
    let mut link: Link =
        serde_json::from_value(value).map_err(|_| Error::Invalid("installer link"))?;
    let mut archived = link
        .extra
        .get("installerCancellations")
        .cloned()
        .map(serde_json::from_value::<Vec<Cancellation>>)
        .transpose()
        .map_err(|_| Error::Invalid("installer cancellation receipts"))?
        .unwrap_or_default();
    if link
        .setup
        .as_ref()
        .is_none_or(|setup| setup.role != Role::Member)
        && !link.extra.contains_key("macRotation")
        && let Some(mut claim) = local_claim(&link)?
        && let Some(receipt) = claim.cancellation()
        && (claim.cancel_pending
            || claim.until <= lease::wall()
            || has_work(&files, &link).unwrap_or(true))
    {
        if !claim.cancel_pending {
            claim.cancel_pending = true;
            SavedLink {
                files: &files,
                previous,
            }
            .keep_claim(&mut link, &claim)?;
        }
        archived.push(receipt);
    }
    if archived.is_empty() {
        return Err(refused(
            "This computer has no installer cancellation receipt.",
        ));
    }
    Ok(archived.iter().map(Cancellation::encode).collect())
}

fn local_claim(link: &Link) -> Result<Option<LocalClaim>, Error> {
    link.extra
        .get("installerClaim")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| Error::Invalid("installer claim"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    nonce: String,
    #[serde(default)]
    ready: bool,
    #[serde(default)]
    work_capable: bool,
    joined_work: Option<super::carried::JoinedWork>,
    #[serde(default)]
    recovery_capable: bool,
    #[serde(default)]
    activation_receipt: bool,
    #[serde(default)]
    activated: bool,
    #[serde(default)]
    portable_activation: bool,
    #[serde(default)]
    copy_credentials: bool,
    #[serde(default)]
    credential_complete: bool,
    #[serde(default)]
    cancelled: bool,
    credential_until: Option<u64>,
    credential_problem: Option<String>,
    seed: Option<Value>,
    seed_part: Option<Part>,
    message: Option<String>,
    docs: Option<Docs>,
}

#[derive(Deserialize)]
struct Docs {
    #[serde(default)]
    give: Vec<Envelope>,
    part: Option<Part>,
}

enum Exchange {
    Enroll,
    Cancel,
    Activate { portable: bool },
    AcknowledgeCredentials,
}

struct Accepted {
    doc: Document,
    activation: bool,
    portable: bool,
    credentials: Option<CredentialCopy>,
}

struct CredentialCopy {
    seed: Result<Value, String>,
    until: Option<u64>,
}

pub async fn join_resolved(home: &Home, name: String, code: &super::ResolvedCode) -> Result<Joined, Error> {
    join_and_reinstall(home, name, &code.invite, code.key.map(JoiningKey::Approved)).await
}

enum JoiningKey {
    Rental { key: [u8; 32], witness: Option<[u8; 32]> },
    Approved([u8; 32]),
}

/// Whether an enrollment here isn't finished, `adopted`: though this computer is a member already (what
/// it brings, or the sign-ins it's given, didn't get through).
pub fn unfinished(home: &std::path::Path, adopted: bool) -> bool {
    let link: Option<Value> = Files::new(home.to_owned()).link().ok().flatten();
    link.is_some_and(|link| {
        let claim = &link["installerClaim"];
        let waits = claim["activationPending"] == true && link["joinWork"].is_object() || claim["credentialsPending"] == true;
        claim.is_object() && (if claim["adopted"] == true { waits } else { !adopted })
    })
}

/// Joins the Kuvo whose data Remove Kuvo kept, with what it has. It left its setup then, or wasn't
/// running to, and then leaves it now. It may have stopped before its main computer said it had heard so:
/// that isn't waited for, as it's added again.
pub async fn join_kept(home: &Home, name: String, input: &super::ResolvedCode) -> Result<Joined, Error> {
    let files = Files::new(home.root().to_owned());
    if crate::leaving::kept_whole(home.root()) {
        if crate::leaving::in_a_setup(home.root()) {
            let previous: Option<Value> = files.link()?;
            let before: Link = serde_json::from_value(previous.clone().unwrap_or_default()).map_err(|_| Error::Invalid("installer link"))?;
            let released = crate::actor::released(&files, &before, KIND)?;
            SavedLink { files: &files, previous }.write(&released)?;
        }
        crate::leaving::note_joining(home.root())?;
    }
    let previous: Option<Value> = files.link()?;
    if let Some(value) = &previous
        && value["localUnlink"]["completed"] == true
    {
        let mut link: Link = serde_json::from_value(value.clone()).map_err(|_| Error::Invalid("installer link"))?;
        link.extra.shift_remove("localUnlink");
        SavedLink { files: &files, previous }.write(&link)?;
    }
    join_resolved(home, name, input).await
}

/// Join a fresh rental using the computer key that was bound to its broker claim.
/// This is only the identity of the computer, not an account/provider bearer.
pub async fn join_rental(
    home: &Home, name: String, input: &str, expected_setup: &str, key: [u8; 32], witness: Option<[u8; 32]>,
) -> Result<Joined, Error> {
    let (code, _) = read_join_code(input)?;
    if code.setup != expected_setup { return Err(Error::Invalid("rental setup")); }
    join_and_reinstall(home, name, input, Some(JoiningKey::Rental { key, witness })).await
}

async fn join_and_reinstall(
    home: &Home,
    name: String,
    input: &str,
    joining_key: Option<JoiningKey>,
) -> Result<Joined, Error> {
    let (joined, prior) = join_at(home, name, input, joining_key).await?;
    if let Some(receipt) = prior.receipt()
        && let Err(error) = wipe::finish_reinstall(home.root(), receipt)
    {
        eprintln!("clearing the former installation’s wipe receipt: {error}");
    }
    Ok(joined)
}

pub fn validate_join_code(input: &str) -> Result<(), Error> {
    read_join_code(input).map(|_| ())
}

/// The same before an install makes anything, for a code whose time is over too. `claimed`: it may be
/// this computer's already, from an install that wasn't finished, and then its time doesn't count.
pub fn check_join_code(input: &str, claimed: bool) -> Result<(), Error> {
    let (code, _) = read_join_code(input)?;
    if !claimed && code.expires <= lease::wall() {
        return Err(refused(EXPIRED));
    }
    Ok(())
}

fn read_join_code(input: &str) -> Result<(Code, Host), Error> {
    let text = input.trim();
    if text.len() <= 4096
        && let Some((version, _)) = text
            .strip_prefix("kuvo-add-")
            .and_then(|token| token.split_once('.'))
        && version != "1"
    {
        let shown = if !version.is_empty()
            && version.len() <= 15
            && version.bytes().all(|b| b.is_ascii_digit())
        {
            version
                .parse::<u64>()
                .map_or_else(|_| "invalid".into(), |n| n.to_string())
        } else {
            "invalid".into()
        };
        return Err(Error::Installer(format!(
            "kuvo-add format version {shown} is unsupported (this build writes 1)."
        )));
    }
    Code::read(text).ok_or_else(|| refused(NO_CODE))
}

async fn join_at(
    home: &Home,
    name: String,
    input: &str,
    joining_key: Option<JoiningKey>,
) -> Result<(Joined, wipe::InstallerWipe), Error> {
    let (code, primary) = read_join_code(input)?;
    let prior = wipe::installer_wipe(home.root(), true).map_err(|source| Error::File {
        action: "checking the earlier wipe at",
        path: home.root().to_owned(),
        source,
    })?;
    if let Some(message) = prior.pending_message() {
        return Err(refused(message));
    }
    // Opening for enrollment never starts a move.
    layout::open(home)?;
    let files = Files::new(home.root().to_owned());
    // The applicant's installer is the only Rust writer while it replaces the local identity.
    let owner = files.path("run/.client-owner");
    let _owner = OwnedLock::acquire(&owner, Duration::ZERO).map_err(|source| Error::File {
        action: "claiming the installer home at",
        path: owner,
        source,
    })?;
    validate_disk(&files)?;
    if kuvo_os::mac_box::mac_home(files.root()) {
        return Err(refused(
            "This Mac cannot connect to the relay in that installer code.",
        ));
    }
    let mut saved_link = SavedLink {
        files: &files,
        previous: files.link()?,
    };
    let mut link: Link = saved_link
        .previous
        .clone()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| Error::Invalid("installer link"))?
        .unwrap_or_default();
    if let Some(JoiningKey::Rental { key, .. }) = joining_key
        && link.key.as_deref().is_some_and(|stored| kuvo_wire::keys::decode_exact::<32>(stored) != Some(key)) {
        return Err(Error::Invalid("rental already has another computer identity"));
    }
    let mut replacing = None;
    let id = hash(&code.token);
    let mut claim = local_claim(&link)?;
    let rental = matches!(joining_key, Some(JoiningKey::Rental { .. }));
    if rental && let Some(held) = &mut claim && held.recovery.is_some() {
        held.seal_rental(&Identity::read(&link)?)?;
        saved_link.keep_claim(&mut link, held)?;
    }
    let adopted_rental = matches!(joining_key, Some(JoiningKey::Rental { key, .. })
        if Identity::read(&link).is_ok_and(|own| own.key == key))
        && !link.extra.contains_key("joinWork")
        && claim.as_ref().is_some_and(|held| held.setup == code.setup && held.adopted
            && !held.credentials_pending && !held.credentials_ack_pending);
    let already_joined = link.setup.as_ref().is_some_and(|setup| {
        setup.role == Role::Member
            && (setup.position.primary == code.primary || adopted_rental)
            && setup.position.id == code.setup
    }) && claim
        .as_ref()
        .is_some_and(|claim| (claim.invite == id || adopted_rental) && claim.adopted);
    check_change(&link)?;
    // Until the main commits activation it may still retire this guest.
    // Only a member in our signed roster can attest that it committed,
    // or take over the exchange after a change of main.
    if already_joined && adopted_rental
        && let Some(JoiningKey::Rental { witness, .. }) = joining_key
        && let Some(saved) = claim.as_mut().filter(|held| held.activation_pending)
    {
        let roster = link.member_list()?;
        let member = |key: &str| roster.boxes.iter().any(|peer| peer.key == key);
        if witness.is_some_and(|from| member(&encode(&from))) {
            saved.activation_pending = false;
            saved.portable_activation = false;
            saved.sealed_recovery = None;
            saved_link.keep_claim(&mut link, saved)?;
        } else if !member(&code.primary) {
            return Err(Error::Conflict);
        }
    }
    let mut cancellation = None;
    if !already_joined {
        link.name
            .get_or_insert_with(|| crate::preferences::truncate(&name, 100));
        let pending_claim = claim.as_ref().filter(|held| {
            held.invite == id
                && !held.adopted
                && link
                    .setup
                    .as_ref()
                    .is_none_or(|setup| setup.role != Role::Member)
        });
        // An interrupted rental installer can have saved the claim just
        // before main changed. The new offer is sealed to the same boot
        // key. Only an empty guest can move on to it, in the same setup.
        // Keep one claim and the same signing key, address and commitment.
        let reissued = matches!(joining_key, Some(JoiningKey::Rental { key, .. })
            if Identity::read(&link).is_ok_and(|own| own.key == key))
            && claim.as_ref().is_some_and(|held| {
                !held.adopted && !held.cancel_pending && held.setup == code.setup && held.invite != id
            })
            && !link.extra.contains_key("joinWork")
            && !has_work(&files, &link)?;
        // Expiry must not send an interrupted rental down the ordinary
        // installer path that rotates identity and carries local work.
        if rental && (link.extra.contains_key("joinWork")
            || !reissued && claim.as_ref().is_some_and(|held| held.invite != id))
        {
            return Err(Error::Conflict);
        }
        if pending_claim.is_some_and(|held| {
            held.cancel_pending || (held.recovery.is_some() && held.until <= lease::wall())
        }) {
            cancellation = Some(refused("This computer could not join."));
        } else if let Err(problem) = check_join(
            &files,
            &link,
            &code,
            &id,
            claim.as_ref().filter(|_| !reissued),
        ) {
            if pending_claim.is_none() {
                return Err(problem);
            }
            cancellation = Some(problem);
        }
        if reissued && cancellation.is_none() {
            let held = claim.as_mut().ok_or(Error::Conflict)?;
            held.invite = id.clone();
            held.until = lease::wall() + CLAIM_LIFETIME;
            link.extra.insert("codeIdentity".into(), json!(id));
            saved_link.keep_claim(&mut link, held)?;
        }
        if cancellation.is_none()
            && link.extra.get("codeIdentity").and_then(Value::as_str) != Some(&id)
            && !claim.as_ref().is_some_and(|claim| claim.invite == id)
        {
            if !link.extra.contains_key("joinWork")
                && (link.extra.contains_key("releasedSetup")
                    || has_work(&files, &link).unwrap_or(true))
            {
                if let Some(work) = super::carried::Work::read(&files, &link)? {
                    link.extra.insert("joinWork".into(), json!(work));
                }
            }
            // A standalone identity that has never been enrolled is still valid: do not
            // replace its setup or local shared data until the new membership is accepted.
            let reuse = keeps_identity(&link)
                && match joining_key {
                    Some(JoiningKey::Approved(key)) => Identity::read(&link)?.key == key,
                    _ => link.extra.contains_key("joinWork"),
                };
            if reuse {
                link.extra.insert("codeIdentity".into(), json!(id));
            } else {
                replacing = Some(Identity::read(&link).ok());
                fresh_keys(&mut link, match joining_key {
                    Some(JoiningKey::Rental { key, .. } | JoiningKey::Approved(key)) => Some(key),
                    None => None,
                })?;
                renew_standalone(&files, &mut link, KIND, claim.take())?;
                link.extra.insert("codeIdentity".into(), json!(id));
            }
        }
        link.extra.entry("phones").or_insert_with(|| json!([]));
    }
    if already_joined
        && claim.as_ref().is_some_and(|claim| {
            !claim.activation_pending
                && !claim.credentials_pending
                && !claim.credentials_ack_pending
        })
    {
        return Ok((
            Joined {
                setup: code.setup,
                primary: code.primary,
            },
            prior,
        ));
    }
    if !already_joined
        && cancellation.is_none()
        && let Some(old) = link.extra.get("joinWork").cloned()
        && let Some(mut work) = super::carried::Work::read(&files, &link)?
    {
        work.keep_origin(serde_json::from_value(old).map_err(|_| Error::Invalid("joining work"))?);
        link.extra.insert("joinWork".into(), json!(work));
    }
    let identity = Identity::read(&link)?;
    if !already_joined && cancellation.is_none() {
        remember_link_key(&mut link, &identity, KIND);
        let held = replacing.map(|old| crate::held_edits::prepare(&files.path("run/bots-held"),
            old.as_ref().map(|identity| &identity.secret), &identity.secret))
            .transpose().map_err(|_| desktop::unmovable())?.unwrap_or_default();
        saved_link.write(&link)?;
        if let Err(error) = crate::held_edits::finish(held) {
            eprintln!("Kept both seals for held bot edits: {error}");
        }
    }
    let name = link.name.clone().unwrap_or(name);
    let (mut relay, mut given) = applicant(&link, &identity, KIND, &code, name)?;
    given.waits_for_activation = rental;
    if let Some(problem) = cancellation {
        let claim = claim.as_mut().ok_or(Error::Conflict)?;
        return cancel_join(
            &mut saved_link,
            &mut link,
            claim,
            &mut relay,
            &primary,
            &mut given,
            problem,
        )
        .await
        .map(|joined| (joined, prior));
    }
    let mut copy = None;
    if !already_joined {
        let accepted = exchange(
            &mut relay,
            &primary,
            &mut given,
            Exchange::Enroll,
            |recovery_capable| {
                check_join(
                    &files,
                    &link,
                    &code,
                    &id,
                    claim.as_ref(),
                )?;
                if !claim.as_ref().is_some_and(|claim| claim.invite == id) {
                    let mut reserved = new_claim(&code, &id, &identity, recovery_capable)?;
                    if rental { reserved.seal_rental(&identity)?; }
                    claim = Some(reserved);
                }
                let reserved = claim.as_ref().ok_or(Error::Conflict)?;
                saved_link.keep_claim(&mut link, reserved)?;
                reserved.commitment(&identity)
            },
        )
        .await;
        if let Some(held) = claim.as_mut()
            && let Err(problem) =
                check_join(&files, &link, &code, &id, Some(held))
        {
            return cancel_join(
                &mut saved_link,
                &mut link,
                held,
                &mut relay,
                &primary,
                &mut given,
                problem,
            )
            .await
            .map(|joined| (joined, prior));
        }
        let accepted = accepted?.ok_or(Error::Invalid("installer membership"))?;
        let saved = claim.as_mut().ok_or(Error::Conflict)?;
        copy = accept(&files, &mut link, &identity, &code, accepted, saved)?;
        saved_link.keep_claim(&mut link, saved)?;
    }
    if already_joined
        && claim
            .as_ref()
            .is_some_and(|claim| claim.credentials_pending)
    {
        copy = exchange(&mut relay, &primary, &mut given, Exchange::Enroll, |_| {
            Ok(None)
        })
        .await?
        .and_then(|accepted| accepted.credentials);
        if copy.is_none() {
            return Err(refused(
                "This computer joined. The selected sign-ins and keys are no longer available.",
            ));
        }
    }
    if let Some(claim) = &mut claim
        && claim.activation_pending
    {
        let activation = exchange(
            &mut relay,
            &primary,
            &mut given,
            Exchange::Activate {
                portable: claim.portable_activation,
            },
            |_| if adopted_rental && claim.invite != id { claim.commitment(&identity) } else { Ok(None) },
        )
        .await;
        if activation.is_ok() {
            if let Some(work) = given.joined.as_ref() {
                super::carried::map_bots(&files, work, &identity.public)?;
            } else if given.work.is_some() {
                return Err(refused(RETRY));
            }
            link.extra.shift_remove("joinWork");
            claim.sealed_recovery = None;
            claim.activation_pending = false;
            claim.portable_activation = false;
            saved_link.keep_claim(&mut link, claim)?;
        } else if given.work.is_some() || rental {
            activation?;
        }
    }
    if let Some(choice) = copy {
        let seed = choice
            .seed
            .map_err(|problem| Error::Installer(format!("This computer joined. {problem}")))?;
        let _copy_lock = crate::seed::lock(&files).map_err(|_| refused(
            "This computer joined. Kuvo couldn’t finish copying the selected sign-ins and keys."
        ))?;
        let expected = saved_link.previous.as_ref().ok_or(Error::Conflict)?;
        if let Err(problem) = crate::seed::apply_installer(&files, &seed, expected).await {
            const AGAIN: &str = "Kuvo couldn’t finish copying the selected sign-ins and keys.";
            return Err(refused(&match problem {
                Some(problem) => format!("This computer joined. {problem} {AGAIN}"),
                None => format!("This computer joined. {AGAIN}"),
            }));
        }
        let claim = claim.as_mut().ok_or(Error::Conflict)?;
        claim.credentials_pending = false;
        claim.credentials_ack_pending = true;
        saved_link.keep_claim(&mut link, claim)?;
    }
    if let Some(claim) = &mut claim
        && !claim.activation_pending
        && claim.credentials_ack_pending
        && exchange(
            &mut relay,
            &primary,
            &mut given,
            Exchange::AcknowledgeCredentials,
            |_| Ok(None),
        )
        .await
        .is_ok()
    {
        claim.credentials_ack_pending = false;
        saved_link.keep_claim(&mut link, claim)?;
    }
    Ok((
        Joined {
            setup: code.setup,
            primary: code.primary,
        },
        prior,
    ))
}

async fn cancel_join(
    saved: &mut SavedLink<'_>,
    link: &mut Link,
    claim: &mut LocalClaim,
    relay: &mut relay::Relay,
    primary: &Host,
    given: &mut Applicant,
    problem: Error,
) -> Result<Joined, Error> {
    const RECOVERY: &str = "Run installer-recovery issue on this computer and installer-recovery apply on the setup’s current main computer.";
    if !claim.cancel_pending {
        claim.cancel_pending = true;
        saved.keep_claim(link, claim)?;
    }
    if claim.recovery.is_some() && claim.until <= lease::wall() {
        return Err(Error::Installer(format!(
            "{problem} The installer claim expired. {RECOVERY}"
        )));
    }
    if let Err(error) = exchange(relay, primary, given, Exchange::Cancel, |_| Ok(None)).await {
        let detail = if claim.recovery.is_some() {
            RECOVERY.to_owned()
        } else {
            format!(
                "{error} Kuvo couldn’t finish cancelling the request. Check Computers on your main computer."
            )
        };
        return Err(Error::Installer(format!("{problem} {detail}")));
    }
    let key = Identity::read(link)?.public;
    link.extra.insert("departedKey".into(), json!(key));
    link.extra.shift_remove("installerClaim");
    saved.write(link)?;
    Err(Error::Installer(format!(
        "{problem} The enrollment was cancelled. This computer kept its own setup."
    )))
}

async fn exchange(
    relay: &mut relay::Relay,
    to: &Host,
    given: &mut Applicant,
    mode: Exchange,
    mut reserve: impl FnMut(bool) -> Result<Option<String>, Error>,
) -> Result<Option<Accepted>, Error> {
    given.nonce = encode(&random::<24>()?);
    given.activation_ack = matches!(mode, Exchange::Activate { .. });
    given.credential_ack = matches!(mode, Exchange::AcknowledgeCredentials);
    given.cancel = matches!(mode, Exchange::Cancel);
    given.confirmed = false;
    given.recovery_commitment = if given.activation_ack { reserve(false)? } else { None };
    // Only one socket exists for this temporary relay address, including the activation round.
    // Subscribing after connect is safe: the timer retries sends until the socket is ready.
    let mut observations = relay.handle().subscribe().ok_or_else(|| refused(OFFLINE))?;
    let max = Duration::from_secs(if given.activation_ack || given.credential_ack {
        5
    } else {
        60
    });
    let mut resend = tokio::time::interval(Duration::from_millis(1800));
    resend.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut parts = Parts::default();
    let mut seed_parts = credentials::Parts::default();
    let mut seed = None;
    let mut membership = None;

    let work_bytes = given
        .work
        .as_ref()
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|_| Error::Invalid("joining work"))?;
    let work_parts = if matches!(mode, Exchange::Enroll | Exchange::Activate { .. }) {
        work_bytes
            .as_ref()
            .filter(|bytes| bytes.len() > 30_000)
            .map(|bytes| credentials::split(bytes))
            .transpose()?
    } else {
        None
    };
    let deadline = tokio::time::sleep(max);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => return Err(refused(RETRY)),
            event = relay.events.recv() => match event {
                Some(relay::Event::Connected(_)) => resend.reset_immediately(),
                Some(relay::Event::Disconnected(_)) | None => return Err(refused(OFFLINE)),
                _ => {}
            },
            _ = resend.tick() => {
                timer_fires::fired(Timer::InstallerJoinRetry);
                let sending_work = given.confirmed || given.activation_ack;
                if let Some(parts) = work_parts.as_ref().filter(|_| sending_work) {
                    let work = given.work.take();
                    for part in parts {
                        given.work_part = Some(part.clone());
                        let payload = serde_json::to_vec(given).expect("installer claim serializes");
                        let _ = relay.sender.installer(to.clone(), payload).await;
                    }
                    given.work_part = None;
                    given.work = work;
                } else {
                    let work = if sending_work { None } else { given.work.take() };
                    let payload = serde_json::to_vec(given).expect("installer claim serializes");
                    let _ = relay.sender.installer(to.clone(), payload).await;
                    if !sending_work { given.work = work; }
                }
            }
            event = observations.recv() => {
                let Ok(event) = event else { continue };
                let relay::RelayEvent::Installer { from, key, payload } = &*event else { continue };
                if *from != to.address || *key != to.key {
                    continue;
                }
                let Ok(reply) = serde_json::from_slice::<Reply>(payload) else { continue };
                if reply.nonce != given.nonce {
                    continue;
                }
                if matches!(mode, Exchange::Cancel) {
                    if reply.cancelled { return Ok(None); }
                    if let Some(message) = reply.message { return Err(Error::Installer(message)); }
                    continue;
                }
                if let Exchange::Activate { portable } = mode {
                    if let Some(message) = reply.message { return Err(Error::Installer(message)); }
                    if reply.activated && (!portable || reply.portable_activation) {
                        given.joined = reply.joined_work;
                        return Ok(None);
                    }
                    continue;
                }
                if matches!(mode, Exchange::AcknowledgeCredentials) {
                    if reply.credential_complete { return Ok(None); }
                    continue;
                }
                if let Some(message) = reply.message {
                    return Err(Error::Installer(message));
                }
                if reply.ready && !given.confirmed {
                    if given.carrying && !reply.work_capable {
                        return Err(refused(&kuvo_peers::needs_newer_kuvo("Your main computer", "add a computer with its own Kuvo work")));
                    }
                    given.recovery_commitment = reserve(reply.recovery_capable)?;
                    given.confirmed = true;
                    resend.reset_immediately();
                    continue;
                }
                if !given.confirmed { continue; }
                if let Some(docs) = reply.docs {
                    let doc = if let Some(part) = docs.part {
                        parts.receive(*key, part).ok().flatten().filter(|doc| doc.kind == Kind::Peers)
                    } else {
                        docs.give.into_iter().filter_map(|env| documents::verify(env).ok()).find(|doc| doc.kind == Kind::Peers)
                    };
                    if let Some(doc) = doc {
                        let accepted = Accepted { doc, activation: reply.activation_receipt, portable: reply.portable_activation, credentials: None };
                        if !reply.copy_credentials {
                            return Ok(Some(accepted));
                        }
                        membership = Some((accepted, reply.credential_until));
                    }
                }
                if let Some(seed_value) = reply.seed.or_else(|| reply.seed_part.and_then(|part| seed_parts.receive(part))) {
                    seed = Some(Ok(seed_value));
                } else if let Some(problem) = reply.credential_problem {
                    seed = Some(Err(problem));
                }
                if membership.is_some() && seed.is_some() {
                    let (mut accepted, until) = membership.take().expect("received membership");
                    accepted.credentials = Some(CredentialCopy { seed: seed.take().expect("received seed"), until });
                    return Ok(Some(accepted));
                }
            }
        }
    }
}

fn adopt(link: &mut Link, identity: &Identity, code: &Code, doc: Document) -> Result<(), Error> {
    adopt_membership(link, identity, &code.setup, &code.primary, &code.relay, doc)
}

/// Make this computer a member of the setup whose signed roster `doc` is, as its main sent it:
/// the one way a member's link is written, whether it joined with an installer code or its Mac
/// brought it along (`super::brought`).
pub(super) fn adopt_membership(
    link: &mut Link,
    identity: &Identity,
    setup: &str,
    primary: &str,
    relay: &str,
    doc: Document,
) -> Result<(), Error> {
    let invalid = || refused("The main computer didn’t send this computer's accepted membership.");
    let position: Position =
        serde_json::from_value(doc.body.get("setup").cloned().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
    let leadership = doc
        .body
        .get("leadershipHash")
        .and_then(Value::as_str)
        .filter(|hash| safe_token(hash, 11, 11));
    if validate_position(&position).is_err()
        || position.id != setup
        || position.primary != primary
        || doc.body.get("managed") != Some(&Value::Bool(true))
        || doc.body.get("checkpointed") != Some(&Value::Bool(true))
        || leadership.is_none()
    {
        return Err(invalid());
    }
    let sign = encode(&doc.origin);
    let value = Value::Object(doc.body.clone());
    let roster = Membership::parse(&value, &position, &sign).map_err(|_| invalid())?;
    if !roster.boxes.iter().any(|each| {
        each.key == identity.public
            && each.sign.as_ref() == Some(&identity.sign)
            && each.address == encode(&address_of(&identity.secret))
    }) {
        return Err(invalid());
    }
    let mut setup = new_setup(position.clone(), sign, Role::Member);
    setup
        .extra
        .insert("leadershipHash".into(), json!(leadership));
    link.setup = Some(setup);
    link.relay = Some(relay.to_owned());
    link.shared.clear();
    link.leadership.clear();
    link.shared_outcomes.clear();
    link.shared_setup = Some(position.id);
    // The signed roster is sufficient to connect. The main sends the full signed
    // replica and checkpoint when the new resident announces availability.
    let membership = Membership {
        extra: Default::default(),
        ..roster
    };
    link.shared.insert(
        SharedKind::MembershipAndAccess,
        Entry {
            sequence: 1,
            value: json!(membership),
            offline_edits: None,
        },
    );
    project_membership(link, &membership, identity)?;
    *link = document::take(link, &doc)?.ok_or_else(invalid)?;
    Ok(())
}

fn refused(message: &str) -> Error {
    Error::Installer(message.into())
}

/// Whether this computer may join as who it is: it was never in another setup.
fn keeps_identity(link: &Link) -> bool {
    link.setup.is_some()
        && check_standalone(link).is_ok()
        && ["releasedSetup", "departedKey", "installerClaim"]
            .iter()
            .all(|field| !link.extra.contains_key(*field))
}

/// The key a computer with work of its own keeps when it joins, so that's the one to approve.
/// Any other computer gets a new one.
pub(super) fn kept_key(home: &Home) -> Option<[u8; 32]> {
    let files = Files::new(home.root().to_owned());
    let link: Link = files.link().ok()??;
    let works = || link.extra.contains_key("joinWork") || has_work(&files, &link).unwrap_or(true);
    if !keeps_identity(&link) || !works() {
        return None;
    }
    Some(Identity::read(&link).ok()?.key)
}

fn fresh_keys(link: &mut Link, approved: Option<[u8; 32]>) -> Result<(), Error> {
    link.key = Some(encode(&match approved {
        Some(key) => key,
        None => random::<32>()?,
    }));
    link.sign = Some(encode(&random::<32>()?));
    link.secret = Some(encode(&random::<32>()?));
    Ok(())
}

// Build the replacement in the caller's private copy. Its checkpoint must
// be durable before the link can select the new signer and relay address.
fn renew_standalone(
    files: &Files,
    link: &mut Link,
    kind: ComputerKind,
    claim: Option<LocalClaim>,
) -> Result<(), Error> {
    let previous_shared = link.shared.clone();
    crate::actor::leave_alone(link);
    let standalone = link.setup.take();
    // The old bootstrap certificate belongs to the old signer.
    link.leadership.clear();
    link.shared_setup = None;
    link.shared.clear();
    link.shared_outcomes.clear();
    if let Some(receipt) = claim.as_ref().and_then(LocalClaim::cancellation) {
        link.extra
            .entry("installerCancellations")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or(Error::Invalid("installer cancellation receipts"))?
            .push(json!(receipt));
    }
    for field in [
        "own",
        "docs",
        "setupReplica",
        "marketplaceKept",
        "installerClaim",
        "phones",
        "appPairing",
        "pairing",
    ] {
        link.extra.shift_remove(field);
    }
    if let Some(standalone) = standalone {
        let released = link.extra.get("releasedSetup").and_then(Value::as_str)
            == Some(&standalone.position.id);
        let own = Identity::read(link)?;
        bootstrap(files, link, &own, kind)?;
        // A released computer may have made new additions while alone. Its
        // candidate setup must retain these even if enrollment is interrupted.
        for (kind, entry) in previous_shared.known {
            // Local settings are reported again under the new key. Copying their
            // old address would make the next check see another computer's work.
            if kind == SharedKind::SetupChoices && entry.value.as_object().is_some_and(|fields| {
                crate::choices::only_own(fields, &standalone.position.primary)
            }) {
                continue;
            }
            if matches!(
                kind,
                SharedKind::QueueLabels
                    | SharedKind::SetupPersonalities
                    | SharedKind::MarketplaceInstallations
                    | SharedKind::SetupTimeZone
                    | SharedKind::SetupStarredModels
                    | SharedKind::SetupUsageDisplay
                    | SharedKind::SetupUsageNotices
                    | SharedKind::SetupChoices
                    | SharedKind::SetupAnalytics
                    | SharedKind::SetupInstructions
                    | SharedKind::SetupQueueUse
                    | SharedKind::SetupSubagents
            ) {
                link.put(&own, kind, entry.value, None, None)?;
            }
        }
        if released {
            let setup = link.setup()?.position.id.clone();
            link.extra.insert("releasedSetup".into(), json!(setup));
        }
    }
    Ok(())
}

fn check_change(link: &Link) -> Result<(), Error> {
    let blocked = [
        "localUnlink",
        "localWipe",
        "removalSource",
        "setupMerge",
        "macRotation",
    ]
    .iter()
    .any(|field| link.extra.get(*field).is_some_and(|value| !value.is_null()));
    if blocked {
        return Err(refused(IN_USE));
    }
    Ok(())
}

fn applicant(
    link: &Link,
    identity: &Identity,
    kind: ComputerKind,
    code: &Code,
    name: String,
) -> Result<(relay::Relay, Applicant), Error> {
    if !crate::relay_allowed(&code.relay) { return Err(refused(OFFLINE)); }
    let relay = relay::Relay::start(relay::Config {
        url: code.relay.clone(),
        secret: random::<32>()?,
        key: identity.key,
        hello: BoxHello {
            v: 1,
            kind: if kind == ComputerKind::Mac {
                PeerKind::Mac
            } else {
                PeerKind::Machine
            },
            name: name.clone(),
            app: env!("CARGO_PKG_VERSION").into(),
            engine: None,
        },
        grants: HashMap::new(),
        peers: Vec::new(),
        legacy_enrollers: vec![],
    });
    let local = identity.self_peer(kind, &name);
    let given = Applicant {
        token: code.token.clone(),
        nonce: String::new(),
        address: local.address.clone(),
        sign: identity.sign.clone(),
        name,
        kind,
        confirmed: false,
        activation_ack: false,
        activation_ack_capable: true,
        waits_for_activation: false,
        recovery_commitment: None,
        credential_receipt: true,
        cancel: false,
        merging: false,
        joined: None,
        work_part: None,
        carrying: link.extra.contains_key("joinWork"),
        work: link
            .extra
            .get("joinWork")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| Error::Invalid("joining work"))?,
        credential_ack: false,
    };
    Ok((relay, given))
}

fn new_claim(
    code: &Code,
    id: &str,
    identity: &Identity,
    recovery_capable: bool,
) -> Result<LocalClaim, Error> {
    let recovery = if recovery_capable {
        Some(Recovery {
            key: identity.public.clone(),
            secret: encode(&random::<24>()?),
        })
    } else {
        None
    };
    Ok(LocalClaim {
        setup: code.setup.clone(),
        invite: id.to_owned(),
        until: lease::wall() + CLAIM_LIFETIME,
        recovery,
        sealed_recovery: None,
        adopted: false,
        activation_pending: false,
        portable_activation: false,
        cancel_pending: false,
        credentials_pending: false,
        credentials_ack_pending: false,
        extra: Default::default(),
    })
}

fn accept(
    files: &Files,
    link: &mut Link,
    identity: &Identity,
    code: &Code,
    accepted: Accepted,
    saved: &mut LocalClaim,
) -> Result<Option<CredentialCopy>, Error> {
    for field in ["own", "docs", "setupReplica", "marketplaceKept"] {
        link.extra.shift_remove(field);
    }
    // The enrollment envelope only carries inline packages that fit.
    // Keep the rest in a partial local copy until the new main confirms
    // its own list. Then the usual kept-skill path offers the missing ones.
    let joining = link
        .extra
        .get("joinWork")
        .and_then(|work| work["marketplace"]["fileSkillsLeftOut"].as_array())
        .cloned();
    let pending = if let Some(names) = joining {
        let previous = match link.value(SharedKind::MarketplaceInstallations) {
            Some(doc) => doc.clone(),
            None => files
                .read("box/marketplace/standalone-v1.json")?
                .ok_or(Error::Conflict)?,
        };
        let mut state = crate::marketplace_data::parse_installations(Some(&previous))
            .map_err(|_| Error::Invalid("joining skill files"))?;
        state
            .skills
            .retain(|skill| names.iter().any(|name| name == &skill.name));
        Some(
            json!({"format":1,"skills":state.skills,"apps":[],"skillsLeftOut":[],"joiningFiles":true}),
        )
    } else {
        None
    };
    crate::actor::subagents::carry(files, link)?;
    crate::actor::instructions::carry(files, link)?;
    crate::actor::leave_alone(link);
    adopt(link, identity, code, accepted.doc)?;
    if let Some(value) = pending {
        link.shared.insert(
            SharedKind::MarketplaceInstallations,
            Entry {
                sequence: 1,
                value,
                offline_edits: None,
            },
        );
    }
    // An earlier installer could archive a cancellation on each expiry.
    // Only after verifying the signed roster for this setup and boot key
    // do we know that none of those earlier claims can need recovery.
    if saved.sealed_recovery.is_some()
        && let Some(rows) = link.extra.get_mut("installerCancellations").and_then(Value::as_array_mut)
    {
        rows.retain(|row| row["setup"] != code.setup || row["key"] != identity.public);
        if rows.is_empty() { link.extra.shift_remove("installerCancellations"); }
    }
    saved.adopted = true;
    saved.activation_pending = accepted.activation;
    saved.portable_activation = accepted.portable && accepted.activation;
    saved.credentials_pending = accepted.credentials.is_some();
    if let Some(until) = accepted.credentials.as_ref().and_then(|copy| copy.until) {
        saved.until = until;
    }
    saved.recovery = None;
    if !saved.activation_pending { saved.sealed_recovery = None; }
    for field in [
        "pairing",
        "appPairing",
        "releasedSetup",
        "releasedWork",
        "releasedDatabaseWork",
        "releasedScopedWork",
        "codeIdentity",
    ] {
        link.extra.shift_remove(field);
    }
    Ok(accepted.credentials)
}
