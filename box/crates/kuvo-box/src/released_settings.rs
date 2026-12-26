//! COMPAT(2027-03-11): Released beta.1 Macs' SSH settings verbs. Use the same settings writer as
//! the routes and the same adoption as the one-time machine move.
//! Goes once no supported upgrade, repair or rollback can reach this older installation.
use std::{
    io::{self, Read},
    process::ExitCode,
    time::Duration,
};

use crate::command::Settings;
use kuvo_services::config::{ConfigPaths, SettingsChanged, SettingsRead, is_key_name, shown_root};
use kuvo_store::{files, format::ObjectFormat, home::Home, locks::OwnedLock};
use serde_json::{Value, json};

const SEED: ObjectFormat = ObjectFormat::additive("Box settings seed");

pub fn run(home: &Home, verb: Settings<'_>) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mac =
        kuvo_os::mac_box::mac_home(home.root());
    let config = ConfigPaths::for_home(home.root(), mac);
    let mut input = String::new();
    if verb != Settings::Read {
        io::stdin().read_to_string(&mut input)?;
    }
    // The seed a Mac sends with `adopt`, refused before anything is written when its format is
    // one this build doesn't know (said as it is, for the Mac to show).
    let seed = match verb {
        Settings::Adopt if !input.trim().is_empty() => match serde_json::from_str::<Value>(&input)? {
            Value::Null => Value::Null,
            given => match SEED.decode(given) {
                Ok(seed) => Value::Object(seed.fields),
                Err(error) => {
                    eprintln!("{error}");
                    return Ok(ExitCode::FAILURE);
                }
            },
        },
        _ => Value::Null,
    };
    // Personalities already goes through the resident. Direct writes
    // must still be on the admitted side after waiting for the input.
    let _selection = matches!(verb, Settings::Key(_) | Settings::Adopt | Settings::Change)
        .then(|| kuvo_keeper::Admission::direct_write(home))
        .transpose()?;
    let answer = match verb {
        Settings::Read => match config.read_settings() {
            SettingsRead::Ok(settings) => {
                json!({"status":200,"settings":settings,"own":config.owns_settings()})
            }
            SettingsRead::Problem(message) => json!({"status":409,"message":message}),
        },
        Settings::Adopt if mac => {
            kuvo_services::git_preferences::keep_old_branch_prefix(&config);
            let settings = match config.read_settings() {
                SettingsRead::Ok(settings) => settings,
                SettingsRead::Problem(_) => Default::default(),
            };
            json!({"status":"own","settings":settings})
        }
        Settings::Adopt => {
            let mut reply =
                kuvo_move::adopt_legacy_settings(home.root(), &shown_root(home.root()), &seed)?;
            kuvo_services::git_preferences::keep_old_branch_prefix(&config);
            if let SettingsRead::Ok(settings) = config.read_settings() {
                reply["settings"] = json!(settings);
            }
            reply
        }
        Settings::Change if !config.owns_settings() => {
            json!({"status":409,"message":"This machine's settings aren't its own yet."})
        }
        Settings::Change => {
            let given: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
            match config.change_settings(&given["changes"]) {
                SettingsChanged::Ok(settings) => json!({"status":200,"settings":settings}),
                SettingsChanged::Err {
                    status,
                    message,
                    problem,
                } => {
                    let mut reply = json!({"status":status,"message":message});
                    if let Some(problem) = problem {
                        reply["problem"] = json!(problem);
                    }
                    reply
                }
            }
        }
        Settings::Key(name) => {
            if !is_key_name(name) || name.contains("__") {
                json!({"status":400,"message":"That isn't a key's name."})
            } else {
                let _lock = OwnedLock::acquire(&config.lock_file, Duration::from_secs(15))?;
                let file = home.settings().join("keys").join(name);
                if input.is_empty() {
                    files::remove_file_synced(&file)?;
                } else {
                    files::write_secret(&file, input.as_bytes())?;
                }
                json!({"status":200})
            }
        }
        Settings::Personalities => personalities(home, &input)?,
    };
    println!("{answer}");
    Ok(ExitCode::SUCCESS)
}

/// beta.1 merges its library with the machine's over SSH. The resident owns the library and
/// its setup save, so the command is handed to it as an internal route, answered as before:
/// the library, with the save beside it.
fn personalities(home: &Home, input: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let given: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let request = json!({"method": "POST", "path": kuvo_setup::PERSONALITY_EXCHANGE, "body": given});
    let mut output = Vec::new();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(kuvo_server::ssh::pipe(
            home.root(),
            kuvo_server::ssh::Command::Route {
                internal: true,
                internal_path: None,
            },
            request.to_string().as_bytes(),
            &mut output,
        ))?;
    let line = output
        .split(|byte| *byte == b'\n')
        .rfind(|line| !line.is_empty())
        .unwrap_or_default();
    let routed: Value = serde_json::from_slice(line)?;
    let mut answer = routed["body"]
        .as_str()
        .and_then(|body| serde_json::from_str::<Value>(body).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    answer["status"] = routed["status"].clone();
    Ok(answer)
}
