//! New sessions on this computer, where nothing else says: the coding agent they start on and how
//! hard its model thinks. The model is Models' own; the mode they start in is on Permissions.

use super::*;
use kuvo_protocol::settings_pages::new_sessions::{AUTOMATIC, agents_offered, model_levels, page};
use kuvo_store::new_sessions as kept;

pub async fn read(ctx: &Context) -> Value {
    let chosen = kept::read(&ctx.settings.home);
    let (offered, config, approval) = tokio::join!(
        ctx.ask(Method::GET, "kuvo/models/offered", None),
        ctx.ask(Method::GET, "kuvo/config", None),
        ctx.ask(Method::GET, "kuvo/approval", None)
    );
    let note = match &offered {
        Ok(offered) => kuvo_protocol::settings_pages::new_sessions::start_note(offered),
        Err(_) => "Couldn’t check which model will start because the model list is unavailable.".into(),
    };
    let offered = offered.ok();
    let agents = offered.as_ref().map(agents_offered);
    let config = config.unwrap_or_default();
    let levels = offered.as_ref().and_then(|offered| model_levels(offered, &config, chosen.agent.as_deref()));
    let mut page = page(agents.as_deref(), levels.as_deref(), chosen.agent.as_deref(), chosen.thinking.as_deref());
    page["groups"][0]["note"] = json!(note);
    match approval {
        Ok(approval) => kuvo_protocol::settings_pages::new_sessions::add_access(&mut page, &approval),
        Err(error) => {
            let words = super::pages::said(error, "Couldn’t check the access level.").await;
            page["notes"].as_array_mut().unwrap().push(json!({"words": words, "tone":"warning"}));
        }
    }
    stamped(page)
}

pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let picked = value.as_str().filter(|picked| at["choices"].as_array().is_some_and(|choices| choices.iter().any(|choice| choice["id"] == *picked)));
    let Some(picked) = picked else {
        return Err(bad("Pick one of its choices."));
    };
    let saved = |error: std::io::Error| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn't be saved: {error}"));
    let home = &ctx.settings.home;
    let chosen = |picked: &str| (picked != AUTOMATIC).then(|| picked.to_owned());
    match at["id"].as_str() {
        Some("default-mode") => super::permissions::change(ctx, at, value).await,
        Some("agent") => kept::change(home, |now| now.agent = chosen(picked)).map_err(saved),
        Some("thinking") => kept::change(home, |now| now.thinking = chosen(picked)).map_err(saved),
        _ => Err(bad("That isn't something to change.")),
    }
}
