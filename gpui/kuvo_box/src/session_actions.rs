//! A session's menu, done by its box (PROTOCOL.md, "A session's actions", `sessions.actions`): what
//! it offers now, each with its button's words and the confirm it asks first, all the box's, and
//! Pin, Rename, Archive and Delete themselves. The box writes the notes the lists go by and refuses
//! one moving to another computer in words; a client draws the menu and the box's answer.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounts::Confirm;
use crate::client::BoxClient;
use crate::error::{Error, Result};
use crate::paths::segment;
use crate::transport::Request;

/// Something its menu offers now: which, its button's words, whether it destroys something, and
/// the confirm a client asks first, where it asks.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Action {
    /// `pin`, `unpin`, `rename`, `archive`, `unarchive`, `delete`; a client draws the ones it has a
    /// control for.
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default)]
    pub confirm: Option<Confirm>,
}

/// What a session's menu offers now, in order; `held`: why none of it can be done now (it's moving
/// to another computer), in words to show.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Actions {
    pub actions: Vec<Action>,
    #[serde(default)]
    pub held: Option<String>,
}

/// The feature of a box that marks every conversation read with one request.
pub const READ_ALL: &str = "sessions.read";
const READ_ONE: &str = "sessions.actions";

/// The unread turn an older computer confirmed read, even if its inventory hasn't caught up.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadMark {
    pub session: String,
    pub unread: f64,
}

/// A read-all answer. Older computers confirm each conversation independently.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadAll {
    pub read: u64,
    pub confirmed: Vec<ReadMark>,
    /// A legacy fan-out can read some conversations even where another refuses.
    pub incomplete: Option<Error>,
}

/// The feature of a box that marks one project's conversations read alone (`POST
/// kuvo/sessions/read?project=`).
pub const READ_PROJECT: &str = "sessions.read.project";

/// The feature of a box that words Remove Project's confirm and offers to delete the folder.
pub const REMOVE_PREVIEW: &str = "projects.remove";

/// The feature of a box that takes Remove Project to the computer that holds the project
/// (`computer=` on both routes). One without it ignores the computer named: never ask it to
/// remove another computer's project.
pub const REMOVE_REMOTE: &str = "projects.remove.remote";

/// Which computer's project Remove Project is for, as this client's box is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectOn<'a> {
    /// The box's own computer.
    Here,
    /// Another of your computers, by its key.
    Computer(&'a str),
}

/// What Remove Project asks first, all in the words of the computer that holds the project: its
/// confirm, and the choice to delete the project's folder too (none where it can't be deleted:
/// the confirm says why).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Removal {
    /// That computer's name, as it gives it.
    #[serde(default)]
    pub computer: Option<String>,
    pub confirm: RemovalConfirm,
    #[serde(rename = "deleteFolder", default)]
    pub delete_folder: Option<DeleteFolder>,
}

/// Remove Project's question, what it comes to (the files kept), and its button.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RemovalConfirm {
    pub title: String,
    pub body: String,
    pub button: String,
}

/// The choice to move the project's folder to the Trash as it's removed: the folder (sent back
/// as it is, to say which), the choice's words, what it comes to and its button, and whether it
/// can be picked now (`message`: why not).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeleteFolder {
    pub directory: String,
    pub label: String,
    pub body: String,
    pub button: String,
    pub can: bool,
    #[serde(default)]
    pub message: Option<String>,
}

/// The session as its box has it after a change (as the engine or the coding agents' bridge lists
/// it).
#[derive(Debug, Clone, Deserialize)]
struct Changed {
    info: Value,
}

fn route(session: &str, action: &str) -> String {
    format!("kuvo/sessions/{}/{action}", segment(session))
}

impl BoxClient {
    /// What a session's menu offers now.
    pub fn session_actions(&self, session: &str) -> Result<Actions> {
        self.get(&route(session, "actions"))
    }

    /// Pins it to the top of the lists, or takes it off: the session as it is now.
    pub fn pin_session(&self, session: &str, pinned: bool) -> Result<Value> {
        self.change(session, "pin", json!({ "pinned": pinned }))
    }

    /// Reads it up to where its last turn ended, as it's opened, on every client: its box says
    /// what that clears (`POST kuvo/sessions/<id>/read`). Whether there was anything new.
    pub fn read_session(&self, session: &str) -> Result<bool> {
        let bulk = self.has_feature(READ_ALL)?;
        self.read_one(session, bulk)
    }

    fn read_one(&self, session: &str, bulk: bool) -> Result<bool> {
        if !self.has_feature(READ_ONE)? {
            return Err(Error::NeedsUpdating { missing: vec![READ_ONE.into()] });
        }
        let request = Request::post(route(session, "read"), json!({}));
        let answer: Value = match self.value(&request) {
            // The Rust computer before bulk read was added could list an older OpenCode
            // conversation before it was imported. Its individual read route didn't import it,
            // but reading its transcript did. Import only after that route says it can't find it,
            // then retry on the same computer. A newer computer handles this itself.
            Err(error) if !bulk && error.status() == Some(404) => {
                let _: Value = self.get(&crate::messages::newest_route(crate::messages::Where::Agents, session, 1))?;
                self.value(&request)?
            }
            result => result?,
        };
        answer["read"].as_bool().ok_or_else(|| Error::BadAnswer("The computer didn’t say whether the conversation was read.".into()))
    }

    /// Mark All as Read on this computer, or only one project's conversations.
    /// Never send a scope to a computer without READ_PROJECT. Computers before READ_ALL
    /// have individual read routes instead; use their own list, not another computer's copy.
    /// None means it cannot mark only the specified project read.
    pub fn read_all(&self, project: Option<&str>) -> Result<Option<ReadAll>> {
        let bulk = self.has_feature(READ_ALL)?;
        let route = match project {
            Some(_) if !bulk || !self.has_feature(READ_PROJECT)? => return Ok(None),
            Some(project) => format!("kuvo/sessions/read?project={}", crate::paths::query_value(project)),
            None if !bulk => return self.read_all_legacy().map(Some),
            None => "kuvo/sessions/read".to_owned(),
        };
        let answer: Value = self.value(&Request::post(route, json!({})))?;
        let read = answer["read"].as_u64().ok_or_else(|| Error::BadAnswer("The computer didn’t say how many conversations were read.".into()))?;
        Ok(Some(ReadAll { read, confirmed: Vec::new(), incomplete: None }))
    }

    fn read_all_legacy(&self) -> Result<ReadAll> {
        if !self.has_feature(READ_ONE)? {
            return Err(Error::NeedsUpdating { missing: vec![READ_ONE.into()] });
        }
        let bots_supported = self.has_feature("bots.state")?;
        let groups_supported = self.has_feature("groups")?;
        let list = self.session_list(None)?;
        let mut read = 0;
        let mut confirmed = Vec::new();
        let mut failed = list.pending.filter(|pending| !pending.is_empty())
            .map(|_| Error::BadAnswer("Not all conversations on this computer could be read.".into()));
        let eligible = |facts: &crate::sessions::Facts| !facts.is_archived() && facts.away != Some(true) && facts.on.is_none();
        let mut sessions: Vec<_> = list.sessions.iter().collect();
        sessions.sort_unstable_by(|a, b| a.0.cmp(b.0));
        for (session, facts) in sessions {
            if let Some(unread) = facts.unread && eligible(facts) {
                match self.read_one(session, false) {
                    Ok(now) => {
                        read += u64::from(now);
                        confirmed.push(ReadMark { session: session.clone(), unread });
                    }
                    Err(error) => { failed.get_or_insert(error); }
                }
            }
        }
        // These older computers also know how to mark their own bots and group chats seen.
        // Bot badges include delegated work, not just the unread turn in the bot's conversation.
        // The old seen route also marks its own conversation read, so do not ask it to touch one
        // whose archived or moved row was excluded above.
        if bots_supported {
            match self.bots_said() {
                Ok(bots) => for bot in bots.bots.into_iter().filter(|bot| !bot.unfinished
                    && list.sessions.get(&bot.session).is_none_or(eligible)) {
                    if let Err(error) = self.bot_seen(&bot.id) {
                        failed.get_or_insert(error);
                    }
                },
                Err(error) => { failed.get_or_insert(error); }
            }
        }
        if groups_supported {
            match self.groups() {
                Ok(groups) => for group in groups.into_iter().filter(|group| group.unread) {
                    match self.group_viewed(&group.id) {
                        Ok(()) => read += 1,
                        Err(error) => { failed.get_or_insert(error); }
                    }
                },
                Err(error) => { failed.get_or_insert(error); }
            }
        }
        Ok(ReadAll { read, confirmed, incomplete: failed })
    }

    /// Archives it, or brings it back.
    pub fn archive_session(&self, session: &str, archived: bool) -> Result<Value> {
        self.change(session, "archive", json!({ "archived": archived }))
    }

    /// Keeps a project of folders on this box, or brings back one removed (Create Project,
    /// `PUT kuvo/projects`): `directory` its main folder (absolute, on its computer),
    /// `folders` its others, `name` where it isn't the main folder's own (the box drops one that
    /// is). A project is one computer's: every folder is on this box.
    pub fn make_project(&self, directory: &str, name: Option<&str>, folders: &[String]) -> Result<()> {
        let mut body = serde_json::Map::new();
        if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
            body.insert("name".into(), json!(name));
        }
        if !folders.is_empty() {
            body.insert("folders".into(), json!(folders));
        }
        let _: Value = self.value(&Request::put(format!("kuvo/projects?directory={}", crate::paths::query_value(directory)), Value::Object(body)))?;
        Ok(())
    }

    /// What Remove Project asks first, in the words of the computer that holds the project
    /// (`GET kuvo/projects/remove`): none from a box of its own computer without it
    /// (`projects.remove`), whose client words it. Another computer's project is asked of this
    /// box only where it takes it there ([`REMOVE_REMOTE`]), else it needs updating; that
    /// computer away, the box refuses in words.
    pub fn project_removal(&self, directory: &str, on: ProjectOn) -> Result<Option<Removal>> {
        if matches!(on, ProjectOn::Here) && !self.has_feature(REMOVE_PREVIEW)? {
            return Ok(None);
        }
        let route = self.removal_route("kuvo/projects/remove", directory, on)?;
        self.get(&route).map(Some)
    }

    /// `route` for `directory`, naming its computer where this box can take it there.
    fn removal_route(&self, route: &str, directory: &str, on: ProjectOn) -> Result<String> {
        let route = format!("{route}?directory={}", crate::paths::query_value(directory));
        let remote = self.has_feature(REMOVE_REMOTE)?;
        Ok(match on {
            ProjectOn::Here if remote => format!("{route}&computer=here"),
            ProjectOn::Here => route,
            ProjectOn::Computer(key) if remote => format!("{route}&computer={}", crate::paths::query_value(key)),
            ProjectOn::Computer(_) => return Err(Error::NeedsUpdating { missing: vec![REMOVE_REMOTE.into()] }),
        })
    }

    /// Remove Project (`DELETE kuvo/projects`), on the computer that holds it (`on`): off its
    /// list, its sessions archived, its settings kept. Its folder and files stay on disk, unless
    /// `delete_folder` is the folder its confirm offered to delete ([`DeleteFolder::directory`]),
    /// picked: that computer moves it to the Trash. A box with [`REMOVE_PREVIEW`] finds the
    /// project's other folders itself; an older one archives the sessions of the folders it's
    /// given, as it lists them. One with a session that couldn't be archived stays, and the box
    /// says why. Another computer's is asked only of a box with [`REMOVE_REMOTE`], never removed
    /// here instead; that computer away, it's refused, not kept to do later.
    pub fn remove_project(&self, directory: &str, on: ProjectOn, delete_folder: Option<&str>) -> Result<()> {
        let route = self.removal_route("kuvo/projects", directory, on)?;
        if !matches!(on, ProjectOn::Here) || self.has_feature(REMOVE_PREVIEW)? {
            let body = delete_folder.map_or_else(|| json!({}), |folder| json!({ "deleteFolder": folder }));
            let _: Value = self.value(&Request { body: Some(body), ..Request::delete(route) })?;
            return Ok(());
        }
        let listed: Value = self.get("kuvo/projects")?;
        let folders: Vec<Value> = listed["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|project| project["directory"] == directory)
            .and_then(|project| project["folders"].as_array().cloned())
            .unwrap_or_default();
        let request = Request { body: Some(json!({ "folders": folders })), ..Request::delete(route) };
        let _: Value = self.value(&request)?;
        Ok(())
    }

    /// Moves a conversation into a project on its box (`POST kuvo/sessions/<id>/move`), its
    /// conversation and all: from then on it works in that project's folders. `directory` is the
    /// project's main folder there. One a coding agent's or a subagent's is refused, in words.
    pub fn move_session(&self, session: &str, directory: &str) -> Result<()> {
        let _: Value = self.value(&Request::post(route(session, "move"), json!({ "directory": directory })))?;
        Ok(())
    }

    /// Names it as written (the box trims it, and refuses none).
    pub fn rename_session(&self, session: &str, title: &str) -> Result<Value> {
        self.change(session, "rename", json!({ "title": title }))
    }

    /// Deletes it for good, where it runs (one gone already is done too).
    pub fn delete_session(&self, session: &str) -> Result<()> {
        let _: Value = self.value(&Request::delete(format!("kuvo/sessions/{}", segment(session))))?;
        Ok(())
    }

    /// What deleting several at once comes to (Delete All), in the box's words: asked once, then
    /// each is deleted with `delete_session`.
    pub fn deletes_confirm(&self, sessions: &[&str]) -> Result<Confirm> {
        self.value(&Request::post("kuvo/sessions/deletes", json!({ "sessions": sessions })))
    }

    fn change(&self, session: &str, action: &str, body: Value) -> Result<Value> {
        let changed: Changed = self.value(&Request::post(route(session, action), body))?;
        Ok(changed.info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PROTOCOL.md, "A session's actions": the menu as the box says it, Delete's confirm in its
    /// words, and one it doesn't know read all the same (a client leaves it out).
    #[test]
    fn the_menu_reads_as_the_box_says_it() {
        let actions: Actions = serde_json::from_value(json!({
            "session": "ses_a",
            "actions": [
                { "id": "pin", "label": "Pin" },
                { "id": "share", "label": "Share" },
                { "id": "delete", "label": "Delete", "destructive": true, "confirm": { "title": "Delete “Trip”?", "message": "Its worktree is deleted too.", "label": "Delete" } }
            ],
            "held": "It’s moving to another computer. Try again once it’s there."
        }))
        .unwrap();
        assert_eq!(actions.actions.iter().map(|action| (action.id.as_str(), action.destructive)).collect::<Vec<_>>(), vec![("pin", false), ("share", false), ("delete", true)]);
        assert_eq!(actions.actions[2].confirm.as_ref().map(|confirm| confirm.message.as_str()), Some("Its worktree is deleted too."));
        assert!(actions.held.is_some());
    }
}
