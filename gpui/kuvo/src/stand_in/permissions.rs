//! What the stand-in box says macOS allows the program it runs under (`kuvo/box/permissions`):
//! as a Mac's own box says it, each permission in words, with what's been put off kept. All made
//! up; nothing asks macOS anything.

use serde_json::{Value, json};

pub(super) fn settings_pane(pane: &str) -> String {
    let extension = if pane == "Privacy_AllFiles" {
        "com.apple.settings.PrivacySecurity.extension"
    } else {
        "com.apple.preference.security"
    };
    format!("x-apple.systempreferences:{extension}?{pane}")
}

/// How the stand-in's permissions stand.
#[derive(Clone, Debug)]
pub struct Permissions {
    /// Whether it runs under such a program at all (a Mac's own box; the sample says not, as a
    /// box still in its app's folder does, so nothing's brought up unless a test says so).
    pub applies: bool,
    /// Whether its helper runs and has said.
    pub known: bool,
    pub screen_recording: bool,
    pub accessibility: bool,
    pub full_disk_access: bool,
    /// What's been put off ("Not Now").
    pub later: Vec<String>,
    /// Where its helper's bundle is.
    pub bundle: String,
    /// Whether you may administer this Mac; macOS asks for an administrator's password otherwise.
    pub administrator: bool,
    /// What its helper was had ask macOS for, in order.
    pub asked: Vec<String>,
    /// One it's waited a while for.
    pub missing: Option<String>,
    /// macOS asks whether to quit its helper and open it again, for the ones allowed now.
    pub reopens: bool,
    /// A box from before it had its helper ask macOS: the helper is dragged into the list.
    pub before_asking: bool,
    /// It can't say now (`503`).
    pub fails: bool,
}

impl Default for Permissions {
    fn default() -> Permissions {
        Permissions { applies: false, known: false, screen_recording: false, accessibility: false, full_disk_access: false, later: Vec::new(), bundle: "/Users/sam/.kuvo-code/bin/Kuvo Helper.app".into(), administrator: true, asked: Vec::new(), missing: None, reopens: false, before_asking: false, fails: false }
    }
}

impl Permissions {
    /// A Mac's own box whose helper says none are allowed.
    pub fn nothing_allowed() -> Permissions {
        Permissions { applies: true, known: true, ..Permissions::default() }
    }

    pub(crate) fn said(&self) -> Value {
        if !self.applies {
            return json!({ "applies": false, "name": null, "known": false, "screenRecording": null, "accessibility": null, "bundle": null, "list": [] });
        }
        let allowed = |allowed: bool| if self.known { json!(allowed) } else { Value::Null };
        let each = |id: &str, name: &str, line: &str, pane: &str, is: bool| {
            let mut waiting = String::from("Switch on Kuvo Helper in the list.");
            if !is && self.missing.as_deref() == Some(id) {
                waiting.push_str(" If it’s on already, take it out with −, then press Open Again.");
            }
            if id != "accessibility" {
                waiting.push_str(" If macOS offers Quit & Reopen, choose it.");
            }
            if !self.administrator {
                waiting.push_str(" macOS asks for an administrator’s name and password.");
            }
            let mut row = json!({ "id": id, "name": name, "line": line, "allowed": allowed(is), "settings": settings_pane(pane), "byHand": true, "byHandLine": "Drag Kuvo Helper into the list in System Settings, then switch it on.", "waitingLine": waiting, "unknownLine": "Kuvo Helper hasn’t said yet.", "asks": self.known && !is && !self.later.iter().any(|later| later == id) });
            if !is && self.missing.as_deref() == Some(id) {
                row["missing"] = json!({ "line": "Not there?", "link": "Drag it in from the Finder." });
            }
            if self.before_asking {
                row.as_object_mut().expect("a row").remove("waitingLine");
            }
            if is && self.reopens && id != "accessibility" {
                row["reopens"] = json!(true);
            }
            row
        };
        json!({
            "applies": true, "name": "Kuvo Helper", "known": self.known,
            "screenRecording": allowed(self.screen_recording), "accessibility": allowed(self.accessibility),
            "bundle": self.bundle,
            "list": [
                each("screenRecording", "Screen Recording", "For agents that look at the screen.", "Privacy_ScreenCapture", self.screen_recording),
                each("accessibility", "Accessibility", "For agents that click and type in other apps.", "Privacy_Accessibility", self.accessibility),
                each("fullDiskAccess", "Files", "For agents that work with your files anywhere on this Mac.", "Privacy_AllFiles", self.full_disk_access),
            ],
        })
    }

    pub fn answer(&mut self, method: &str, route: &str, body: &Value) -> Option<(u16, Value)> {
        if route != "kuvo/box/permissions" {
            return None;
        }
        Some(match method {
            _ if self.fails => (503, json!({ "message": "Kuvo on this Mac isn’t answering." })),
            "GET" => (200, self.said()),
            "POST" if body["ask"].is_string() && self.applies && !self.before_asking => {
                self.asked.extend(body["ask"].as_str().map(str::to_owned));
                (200, self.said())
            }
            "POST" => match body["later"].as_str() {
                Some(id @ ("screenRecording" | "accessibility" | "fullDiskAccess")) if self.applies => {
                    if !self.later.iter().any(|later| later == id) {
                        self.later.push(id.to_owned());
                    }
                    (200, self.said())
                }
                Some("screenRecording" | "accessibility" | "fullDiskAccess") => (409, json!({ "message": "Nothing on this computer needs macOS's permission." })),
                _ => (400, json!({ "message": "Say which permission to ask for, or to ask about later." })),
            },
            _ => (405, json!({})),
        })
    }
}
