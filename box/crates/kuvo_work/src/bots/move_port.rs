//! The bot's own folder and description are owned by the work service; the
//! peer mover needs only its root and the model remapping on arrival.
use super::{here::BotHere, own_keys};
use kuvo_peers::moves::{BotMove, BotMovePort, ModelSelection};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

struct Port(PathBuf);

pub fn port(home: &Path) -> Arc<dyn BotMovePort> {
    Arc::new(Port(home.join("bots")))
}

impl BotMovePort for Port {
    fn inspect(&self, id: &str) -> Option<BotMove> {
        let bot = BotHere::read(&self.0, id)?;
        let intent = self.0.parent()?.join("run/bots-deleting").join(format!("{id}.json"));
        if !matches!(intent.try_exists(), Ok(false)) {
            return None;
        }
        Some(BotMove {
            root: bot.session.clone(),
            name: bot.name().into(),
            model: bot
                .described
                .get("model")
                .cloned()
                .and_then(|model| serde_json::from_value(model).ok()),
            project: bot
                .field("project")
                .filter(|project| !project.is_empty())
                .is_some(),
        })
    }

    fn arrived(
        &self,
        id: &str,
        root: &str,
        model: Option<&ModelSelection>,
        came: Option<&ModelSelection>,
    ) -> io::Result<()> {
        let bot = BotHere::read(&self.0, id)
            .filter(|bot| bot.session == root)
            .ok_or_else(|| {
                io::Error::other("The moved bot's conversation did not come through.")
            })?;
        // (Its rules and what it's told name its folder there, whatever that was: `follow_arrivals`.)
        super::tell::note_told(&bot.folder, &[("rules", "")]);
        if let Some(model) = model {
            super::here::change_description(
                &bot.folder,
                |saved| {
                    let Some(mut saved) = saved else {
                        return Ok(None);
                    };
                    let Some(old) = saved.get_mut("model").filter(|value| value.is_object()) else {
                        return Ok(None);
                    };
                    let same = came.is_some_and(|came| {
                        old["providerID"] == came.provider && old["id"] == came.id
                    });
                    if same && !model.id.is_empty() {
                        old["id"] = model.id.clone().into();
                    }
                    old["providerID"] = model.provider.clone().into();
                    Ok(Some(saved))
                },
                true,
            )?;
        }
        // The folder it works in here: its watches run there. (One in a project doesn't move.)
        let workspace = bot.folder.join("workspace").display().to_string();
        kuvo_store::files::write_atomic(&bot.folder.join("directory"), workspace.as_bytes())?;
        own_keys::drop_own_servers(&bot.folder)?;
        Ok(())
    }
}
