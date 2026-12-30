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


/// A read-all answer: how many conversations its box marked read.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadAll {
    pub read: u64,
}

/// The feature of a box that marks one project's conversations read alone (`POST
/// kuvo/sessions/read?project=`).
pub const READ_PROJECT: &str = "sessions.read.project";

/// The feature of a box that takes Remove Project to the computer that holds the project
/// (`computer=` on both routes). One without it ignores the computer named: never ask it to
/// remove another computer's project.
pub const REMOVE_REMOTE: &str = "projects.remove.remote";

/// This box keeps what's read of a computer that sleeps, until that one is awake.
pub const READ_MARKS: &str = "sandbox.read-marks";

/// Who says what removing a project on another computer comes to: that computer (woken before it's
/// asked), or this one's box from what it keeps, for one that sleeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalSaid {
    Live,
    Kept,
}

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
    pub computer: String,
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
/// can be picked now.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeleteFolder {
    pub directory: String,
    pub label: String,
    pub body: String,
    pub button: String,
    pub can: bool,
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
        self.menu(&route(session, "actions"), false)
    }

    /// The same for a session on the computer `from`, which sleeps: said by this box from the row
    /// it keeps, so that computer isn't woken for a menu ([`crate::boxes::WAITS_FOR_WORK`]).
    pub fn session_actions_from(&self, session: &str, from: &str) -> Result<Actions> {
        self.menu(&format!("{}?from={}", route(session, "actions"), crate::paths::query_value(from)), true)
    }

    fn menu(&self, route: &str, kept: bool) -> Result<Actions> {
        #[derive(Deserialize)]
        struct Menu { #[serde(flatten)] list: Actions, seen: Option<Value> }
        let mut menu: Menu = self.get(route)?;
        for confirm in menu.list.actions.iter_mut().filter_map(|action| action.confirm.as_mut()) {
            confirm.kept = kept;
            confirm.seen = menu.seen.take();
        }
        Ok(menu.list)
    }

    /// Pins it to the top of the lists, or takes it off: the session as it is now.
    pub fn pin_session(&self, session: &str, pinned: bool) -> Result<Value> {
        self.change(session, "pin", json!({ "pinned": pinned }))
    }

    /// Reads it up to where its last turn ended, as it's opened, on every client: its box says
    /// what that clears (`POST kuvo/sessions/<id>/read`). Whether there was anything new.
    pub fn read_session(&self, session: &str) -> Result<bool> {
        let answer: Value = self.value(&Request::post(route(session, "read"), json!({})))?;
        answer["read"].as_bool().ok_or_else(|| Error::BadAnswer("The computer didn’t say whether the conversation was read.".into()))
    }

    /// Mark Everything as Read on this computer, or only one project's conversations.
    pub fn read_all(&self, project: Option<&str>) -> Result<ReadAll> {
        let route = match project {
            Some(project) => format!("kuvo/sessions/read?project={}", crate::paths::query_value(project)),
            None => "kuvo/sessions/read".to_owned(),
        };
        let answer: Value = self.value(&Request::post(route, json!({})))?;
        let read = answer["read"].as_u64().ok_or_else(|| Error::BadAnswer("The computer didn’t say how many conversations were read.".into()))?;
        Ok(ReadAll { read })
    }

    /// The same for the computer `on`, which sleeps: counted here at once, and it goes along the
    /// next time that one is awake ([`READ_MARKS`]).
    pub fn read_all_later(&self, on: &str, project: Option<&str>) -> Result<()> {
        let project = project.map(|project| format!("&project={}", crate::paths::query_value(project))).unwrap_or_default();
        let _: Value = self.value(&Request::post(format!("kuvo/sessions/read?computer={}{project}", crate::paths::query_value(on)), json!({})))?;
        Ok(())
    }

    /// [`BoxClient::read_session`] for one on the computer `on`, which sleeps ([`READ_MARKS`]).
    pub fn read_session_later(&self, session: &str, on: &str) -> Result<bool> {
        let answer: Value = self.value(&Request::post(format!("{}?computer={}", route(session, "read"), crate::paths::query_value(on)), json!({})))?;
        answer["read"].as_bool().ok_or_else(|| Error::BadAnswer("The computer didn’t say whether the conversation was read.".into()))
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

    /// Ask the computer holding the project for the confirmation and any folder choice.
    pub fn project_removal(&self, directory: &str, on: ProjectOn, said: RemovalSaid) -> Result<Removal> {
        let route = self.removal_route("kuvo/projects/remove", directory, on)?;
        // (Asked for by name: a kept answer can't say what deleting the folder would lose.)
        self.get(&match (on, said) {
            (ProjectOn::Here, _) => route,
            (_, RemovalSaid::Live) => format!("{route}&confirm=live"),
            (_, RemovalSaid::Kept) => format!("{route}&confirm=kept"),
        })
    }

    /// `route` for `directory`, naming its computer where this box can take it there.
    fn removal_route(&self, route: &str, directory: &str, on: ProjectOn) -> Result<String> {
        let route = format!("{route}?directory={}", crate::paths::query_value(directory));
        Ok(match on {
            ProjectOn::Here => format!("{route}&computer=here"),
            ProjectOn::Computer(key) if self.has_feature(REMOVE_REMOTE)? => format!("{route}&computer={}", crate::paths::query_value(key)),
            ProjectOn::Computer(_) => return Err(Error::NeedsUpdating { missing: vec![REMOVE_REMOTE.into()] }),
        })
    }

    /// Remove Project (`DELETE kuvo/projects`), on the computer that holds it (`on`): off its
    /// list, its sessions archived, its settings kept. Its folder and files stay on disk, unless
    /// `delete_folder` is the folder its confirm offered to delete ([`DeleteFolder::directory`]),
    /// picked. The computer moves that folder to the Trash. Remote removal requires
    /// [`REMOVE_REMOTE`] so another computer's project can never be removed here.
    pub fn remove_project(&self, directory: &str, on: ProjectOn, delete_folder: Option<&str>) -> Result<()> {
        let route = self.removal_route("kuvo/projects", directory, on)?;
        let body = delete_folder.map_or_else(|| json!({}), |folder| json!({ "deleteFolder": folder }));
        let _: Value = self.value(&Request { body: Some(body), ..Request::delete(route) })?;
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

    /// Return what the menu showed, including any worktree its question named.
    pub fn delete_session(&self, session: &str, confirm: Option<&Confirm>) -> Result<()> {
        let mut body = confirm.and_then(|c| c.named.as_ref()).map(|named| json!({ "named": named }));
        if let Some(seen) = confirm.and_then(|c| c.seen.as_ref()) {
            body.get_or_insert_with(|| json!({}))["seen"] = seen.clone();
        }
        let _: Value = self.value(&Request { body, ..Request::delete(format!("kuvo/sessions/{}", segment(session))) })?;
        if let Some(copies) = self.transport().picture_copies() {
            copies.forget(session);
        }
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
