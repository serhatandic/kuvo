//! New sessions, where nothing else says: the model they start on, how hard it thinks, and how
//! their branches are named. The mode they start in is Permissions'.
use super::*;
use kuvo_protocol::settings_pages::{models, new_sessions::{AUTOMATIC, LEVEL, PREFIX, clean_prefix, page, prefix}};
use kuvo_store::new_sessions as kept;

pub async fn read(ctx: &Context) -> Value {
    let (config, offered) = tokio::join!(
        ctx.ask(Method::GET, "kuvo/config", None),
        ctx.ask(Method::GET, "kuvo/models/offered?for=defaults", None)
    );
    let config = match config {
        Ok(config) => config,
        Err(error) => return pages::unread_from(ctx, "new-sessions", "New Sessions", error, "How new sessions start couldn’t be read.").await,
    };
    stamped(page(&config, offered.as_ref().ok(), kept::read(&ctx.settings.home).thinking.as_deref()))
}

pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    match at["id"].as_str() {
        Some(PREFIX) => {
            let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
            if at["value"] != prefix(&config["branch_prefix"]) {
                return Err(stale(read(ctx).await));
            }
            let typed = value.as_str().ok_or_else(|| bad("Give it as text."))?;
            ctx.ask(Method::PATCH, "kuvo/config", Some(json!({ "changes": [{ "path": ["branch_prefix"], "value": clean_prefix(typed), "was": config["branch_prefix"] }] }))).await?;
            Ok(())
        }
        Some(id) if id == models::NEW.id => model_settings::change_model(ctx, at, value).await,
        Some(LEVEL) => {
            let picked = value.as_str().filter(|picked| at["choices"].as_array().is_some_and(|choices| choices.iter().any(|choice| choice["id"] == *picked)));
            let picked = picked.ok_or_else(|| bad("Pick one of its choices."))?;
            kept::change(&ctx.settings.home, |now| now.thinking = (picked != AUTOMATIC).then(|| picked.to_owned()))
                .map_err(|error| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn't be saved: {error}")))
        }
        _ => Err(bad("That isn't something to change.")),
    }
}
