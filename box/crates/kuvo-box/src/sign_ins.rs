//! The desktop explicitly asks the old app to hand its saved sign-ins over.
use std::{
    env, fs, io,
    path::Path,
    sync::{Arc, Mutex},
};

use http::StatusCode;
use kuvo_os::{platform::Account, process::Spawn};
use kuvo_protocol::routes::{get_kuvo_box_rehome as status, post_kuvo_box_rehome as start};
use kuvo_server::{Access, Caller, LocalOrigin, Refusal, Registry, RouteReply, Transport};
use kuvo_store::{files, home::Home};
use serde_json::{Value, json};

pub fn register(routes: &mut Registry, home: Home) {
    let queried = home.clone();
    routes.register::<status::Spec, _, _>(Access::Any, move |call| {
        let home = queried.clone();
        let local_app = local_app(&call.request.caller);
        async move {
            let status = tokio::task::spawn_blocking(move || {
                if local_app {
                    local_status(&home)
                } else {
                    hide_sign_ins(kuvo_move::rehome_status(&home))
                }
            })
            .await
            .map_err(|_| failed())?;
            Ok(RouteReply::json::<200>(
                serde_json::from_value(status).map_err(|_| failed())?,
            ))
        }
    });
    let starting = Arc::new(Mutex::new(()));
    routes.register::<start::Spec, _, _>(Access::Any, move |call| {
        let home = home.clone();
        let starting = starting.clone();
        async move {
            if !local_app(&call.request.caller) {
                return Err(Refusal::new(
                    StatusCode::FORBIDDEN,
                    "Your saved sign-ins come over from Kuvo on the Mac they were saved on.",
                ));
            }
            let body = serde_json::from_slice::<Value>(&call.request.body).unwrap_or_default();
            if let Some(dismissed) = body["signInsDismissed"].as_bool() {
                let status = tokio::task::spawn_blocking(move || {
                    let _guard = starting.lock().map_err(|_| failed())?;
                    let account = Account::current().map_err(|_| failed())?.home;
                    kuvo_move::mac::set_sign_ins_dismissed(&home, &account, dismissed).map_err(
                        |_| {
                            Refusal::new(
                                StatusCode::CONFLICT,
                                "Kuvo couldn't change the saved sign-in offer on this computer.",
                            )
                        },
                    )?;
                    Ok::<_, Refusal>(local_status(&home))
                })
                .await
                .map_err(|_| failed())??;
                return Ok(RouteReply::json::<200>(
                    serde_json::from_value(status).map_err(|_| failed())?,
                ));
            }
            if body["signIns"] != true {
                return Err(Refusal::new(
                    StatusCode::BAD_REQUEST,
                    "Say Move Now (now) or Move Back (back).",
                ));
            }
            let (started, status) = tokio::task::spawn_blocking(move || {
                let _guard = starting.lock().map_err(|_| failed())?;
                launch(&home)
            })
            .await
            .map_err(|_| failed())??;
            let status = serde_json::from_value(with_card(status)).map_err(|_| failed())?;
            Ok(if started {
                RouteReply::json::<202>(status)
            } else {
                RouteReply::json::<200>(status)
            })
        }
    });
}

fn local_app(caller: &Caller) -> bool {
    matches!(
        caller,
        Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            ..
        })
    )
}

fn hide_sign_ins(mut status: Value) -> Value {
    if let Some(owed) = status["owed"].as_array_mut() {
        owed.retain(|part| part != "passwords");
    }
    if let Some(fields) = status.as_object_mut() {
        for field in [
            "signIns",
            "signInsDismissed",
            "signInsWaiting",
            "signInsCard",
        ] {
            fields.remove(field);
        }
    }
    status
}

fn local_status(home: &Home) -> Value {
    let mut status = kuvo_move::rehome_status(home);
    let account = Account::current().ok().map(|account| account.home);
    if let Some(account) =
        account.filter(|account| kuvo_move::mac::owns_sign_ins_home(home, account))
    {
        if status["signIns"]["state"] != "asking" {
            if let Some(count) = kuvo_move::mac::sign_ins_waiting(home, &account) {
                status["signInsWaiting"] = count.into();
            }
        }
    } else {
        return hide_sign_ins(status);
    }
    with_card(status)
}

fn with_card(mut status: Value) -> Value {
    if status["signInsDismissed"] == true {
        return status;
    }
    let receipt = &status["signIns"];
    let owed = status["state"] == "done"
        && status["way"] == "move"
        && status["owed"]
            .as_array()
            .is_some_and(|owed| owed.iter().any(|p| p == "passwords"));
    let count = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let start = |title: &str| {
        json!({"id":"start","title":title,"confirm":{
        "title":"Bring over Kuvo 0.7’s saved passwords?",
        "body":"macOS will ask whether Kuvo may read them from your Keychain: choose Always Allow, and type your Mac’s password if it asks. Each one is checked in the vault before it’s counted; any that can’t be stay in the Keychain, as they are.",
        "button":"Continue"}} )
    };
    let dismiss = |title: &str| json!({"id":"dismiss","title":title});
    let card = match receipt["state"].as_str() {
        Some("asking") => {
            json!({"state":"asking","title":"Bringing Over Your Saved Passwords","line":"If macOS asks whether Kuvo may use your Keychain, choose Always Allow.",
            "busy":match (receipt["processed"].as_u64(), receipt["total"].as_u64()) { (Some(done), Some(total)) if total > 0 => format!("{done} of {total}…"), _ => "Waiting for macOS…".into() }})
        }
        Some("done") => {
            let skipped = receipt["skipped"].as_array().map_or(0, |v| v.len());
            let mut lines = Vec::new();
            if let Some(kept) = receipt["kept"].as_u64().filter(|n| *n > 0) {
                lines.push(format!(
                    "{} already in the vault.",
                    count(kept, "was", "were")
                ));
            }
            if skipped > 0 {
                lines.push(format!(
                    "{} skipped and stay in the Keychain, as they were.",
                    count(skipped as u64, "was", "were")
                ));
            }
            if lines.is_empty() {
                if let Some(message) = receipt["message"].as_str() {
                    lines.push(message.into());
                }
            }
            let mut actions = Vec::new();
            if skipped > 0 {
                actions.push(json!({"id":"why","title":format!("Why {skipped} Skipped…"),"details":{
                    "title":format!("{} Stayed in the Keychain",count(skipped as u64,"Sign-in","Sign-ins")),
                    "line":"Nothing was taken out of the Keychain for these. Add them by hand if you need them.",
                    "button":"Done"
                }}));
            }
            actions.push(dismiss("Done"));
            json!({"state":"done","title":receipt["added"].as_u64().map(|n|format!("Brought over {}",count(n,"sign-in","sign-ins"))).unwrap_or_else(||"Brought Over Your Saved Passwords".into()),
                "line":lines.join(" "),"actions":actions,"badge":{"words":"Done","tone":"good"}})
        }
        Some("failed") => {
            json!({"state":"failed","title":"Couldn’t Bring Them Over","line":if receipt["failure"] == "denied" {
            "macOS didn’t allow Kuvo to read the Keychain (Deny was chosen). Nothing was moved; your 0.7 passwords are where they were."
        } else { receipt["message"].as_str().unwrap_or("They couldn’t be brought over. Nothing was moved; your 0.7 passwords are where they were.") },
        "actions":[dismiss("Not Now"),start("Try Again…")],"badge":{"words":"Not Done","tone":"warning"}})
        }
        _ if owed => {
            json!({"state":"offered","title":"Bring Over Your Saved Passwords","line":format!("Kuvo 0.7 kept {} in this Mac’s Keychain. Bring them into the vault so you and your bots can use them again.",receipt_count(&status)),
            "actions":[dismiss("Not Now"),start("Bring Over…")]})
        }
        _ => return status,
    };
    status["signInsCard"] = card;
    status["signInsCard"]["group"] = json!("From Kuvo 0.7");
    status
}

fn receipt_count(status: &Value) -> String {
    match status["signInsWaiting"].as_u64() {
        Some(1) => "1 website sign-in".into(),
        Some(n) => format!("{n} website sign-ins"),
        None => "website sign-ins".into(),
    }
}

fn launch(home: &Home) -> Result<(bool, Value), Refusal> {
    let system = Account::current().map_err(|_| failed())?.home;
    if !kuvo_move::mac::owns_sign_ins_home(home, &system) {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "There are no saved sign-ins to bring over on this computer.",
        ));
    }
    let status = kuvo_move::rehome_status(home);
    if status["signIns"]["state"] == "asking" {
        return Ok((false, status));
    }
    if status["state"] != "done"
        || status["way"] != "move"
        || !status["owed"]
            .as_array()
            .is_some_and(|owed| owed.iter().any(|part| part == "passwords"))
    {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "There are no saved sign-ins left to bring over.",
        ));
    }
    let executable = env::current_exe().map_err(|_| failed())?;
    let mut launch = Spawn::new(executable, env::vars_os().collect());
    launch.cwd = Some(home.root().to_owned());
    launch.args = ["rehome".into(), ".kuvo-code".into(), "--sign-ins".into()].into();
    let mut child = launch
        .spawn_recoverable("kuvo-saved-site-transfer")
        .map_err(|_| failed())?;
    let pid = child.identity().pid.to_string();
    let mark = home.root().join("updates/rehome/sign-ins.pid");
    files::write_secret(&mark, pid.as_bytes()).map_err(|_| failed())?;
    child.leave_running_on_drop();
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = remove_own_mark(&mark, &pid);
    });
    Ok((true, kuvo_move::rehome_status(home)))
}

fn remove_own_mark(mark: &Path, pid: &str) -> io::Result<()> {
    if fs::read_to_string(mark).is_ok_and(|kept| kept.trim() == pid) {
        fs::remove_file(mark)?;
    }
    Ok(())
}

fn failed() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "Kuvo couldn't start bringing your saved sign-ins over. Try again.",
    )
}

#[cfg(test)]
mod card_tests {
    use super::*;

    #[test]
    fn import_card_follows_receipts_and_dismissal() {
        let mut status =
            json!({"state":"done","way":"move","owed":["passwords"],"signInsWaiting":1});
        let card = with_card(status.clone())["signInsCard"].clone();
        assert_eq!(card["state"], "offered");
        assert!(card["line"].as_str().unwrap().contains("1 website sign-in"));
        assert_eq!(card["actions"][1]["confirm"]["button"], "Continue");
        status["signIns"] = json!({"state":"asking","processed":2,"total":3});
        assert_eq!(with_card(status.clone())["signInsCard"]["busy"], "2 of 3…");
        status["signIns"] = json!({"state":"done","added":2,"kept":1,"skipped":[{"site":"example.com","why":"Missing"}]});
        assert_eq!(
            with_card(status.clone())["signInsCard"]["actions"][0]["title"],
            "Why 1 Skipped…"
        );
        assert_eq!(
            with_card(status.clone())["signInsCard"]["actions"][0]["details"]["title"],
            "1 Sign-in Stayed in the Keychain"
        );
        assert!(hide_sign_ins(with_card(status.clone()))["signInsCard"].is_null());
        status["signIns"] = json!({"state":"failed","failure":"denied"});
        assert!(
            with_card(status.clone())["signInsCard"]["line"]
                .as_str()
                .unwrap()
                .contains("Deny")
        );
        status["signInsDismissed"] = json!(true);
        assert!(with_card(status)["signInsCard"].is_null());
        assert!(with_card(json!({"state":"done","way":"move","owed":[]}))["signInsCard"].is_null());
    }
}
