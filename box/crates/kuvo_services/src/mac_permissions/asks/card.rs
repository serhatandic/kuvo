//! Each permission uses the same words, 20-second help and pane as the Settings row.
//! Keep the regular permission choices usable by older apps too.
use super::*;
use kuvo_engine::ExternalCard;
use kuvo_protocol::settings_pages::computer;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct View {
    pub allowed: Option<bool>,
    pub at: Option<AtScreen>,
    waiting: Option<String>,
    missing: bool,
}

impl Permission {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::ScreenRecording => "Screen Recording",
            Self::Accessibility => "Accessibility",
            Self::FullDiskAccess => "Full Disk Access",
        }
    }

    pub(super) fn question(self, name: &str) -> String {
        format!("Allow {} on {name}?", self.title())
    }

    fn scope(self) -> &'static str {
        match self {
            Self::ScreenRecording => "Turn on Kuvo Helper to let agents see the screen.",
            Self::Accessibility => "Turn on Kuvo Helper to let agents click and type in other apps.",
            Self::FullDiskAccess => "This lets agents read and change protected files across this Mac.",
        }
    }
}

impl View {
    pub fn of(key: Permission, facts: &read::Status200, at: Option<AtScreen>, opened: bool) -> Self {
        let Some(row) = facts.list.iter().find(|row| {
            matches!(
                (key, &row.id),
                (Permission::ScreenRecording, WireId::ScreenRecording)
                    | (Permission::Accessibility, WireId::Accessibility)
                    | (Permission::FullDiskAccess, WireId::FullDiskAccess)
            )
        }) else {
            return Self::default();
        };
        Self::from_row(row, at, opened)
    }

    pub(super) fn from_row(row: &Row, at: Option<AtScreen>, opened: bool) -> Self {
        Self {
            allowed: match row.allowed {
                Nullable::Value(on) => Some(on),
                Nullable::Null(_) => None,
            },
            at,
            waiting: if opened { row.waiting_line.clone() } else { None },
            missing: opened && row.missing.is_some(),
        }
    }

    pub fn card(
        &self,
        owner: &Waiter,
        count: usize,
        name: &str,
        viewer: &DispatchRequest,
    ) -> Result<ExternalAsk, Refusal> {
        let key = owner.permission;
        let title = key.question(name);
        let choice = |answer: &str, title: &str| json!({"answer":answer,"title":title,"named":null,"placeholder":null,"help":null,"spoken":null});
        let mut choices = Vec::new();
        let mut message = None;
        let mut note = match (self.allowed, self.at) {
            (None, _) => "Waiting for Kuvo Helper to confirm access…".into(),
            (Some(true), _) => "Saving the answer…".into(),
            (_, Some(AtScreen::Nobody)) => computer::nobody_at(name),
            (_, Some(AtScreen::Someone)) => computer::someone_at(name),
            (_, None) => computer::screen_unknown(name, key.name()),
            (_, Some(AtScreen::You)) => {
                let local = local(&viewer.caller);
                choices.push(choice(
                    "once",
                    if self.waiting.is_some() {
                        "Open Again"
                    } else {
                        "Open System Settings"
                    },
                ));
                if let Some(line) = &self.waiting {
                    message = Some(line.clone());
                    if self.missing {
                        let mut show = choice("once", "Show Kuvo Helper in Finder");
                        show["item"] = json!("finder");
                        choices.push(show);
                    }
                    if local {
                        "Work resumes automatically.".into()
                    } else {
                        format!("System Settings opens on {name}’s screen. Work resumes automatically.")
                    }
                } else if local {
                    key.scope().into()
                } else {
                    format!("System Settings opens on {name}’s screen.")
                }
            }
        };
        if count == 2 {
            note.push_str(" This applies to both agents waiting on this Mac.");
        } else if count > 2 {
            note.push_str(&format!(" This applies to all {count} agents waiting on this Mac."));
        }
        choices.push(choice("reject", "Not Now"));
        let card = serde_json::from_value(json!({
            "id":owner.id, "session":owner.session, "kind":"permission", "posted":true,
            "title":title, "message":message, "command":null, "files":[], "resources":[], "choices":choices,
            "shown":{"title":title, "why":owner.why, "note":note, "about":"macPermission", "waits":false}
        }))
        .map_err(|_| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "Kuvo couldn’t show this permission."))?;
        Ok(ExternalAsk {
            at: owner.at,
            card: ExternalCard::Mac(card),
        })
    }
}
