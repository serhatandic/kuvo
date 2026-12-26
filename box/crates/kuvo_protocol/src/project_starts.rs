//! Shared words for a project's question. Only the box decides whether to ask and which
//! agents it can hold. Each line quotes the file exactly as the reader supplied it.
use serde::Deserialize;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Entry {
    pub digest: String,
    pub kind: String,
    pub name: String,
    pub what: String,
    /// Whether a server is an address to connect to. (Its text alone could look like one.)
    pub connects: bool,
    pub file: String,
    pub state: String,
    pub new: bool,
    pub agents: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Agent {
    pub name: String,
    pub holds: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Project {
    pub folder: String,
    pub asks: bool,
    pub held: bool,
    pub unread: Option<String>,
    pub agents: Vec<Agent>,
    pub entries: Vec<Entry>,
}

pub fn title(folder: &str) -> String {
    let name = folder.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(folder);
    let mut chars = name.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_else(|| folder.to_owned())
}

fn remote(entry: &Entry) -> bool {
    entry.kind == "server" && entry.connects
}

impl Entry {
    fn runs_program(&self) -> bool {
        match self.kind.as_str() {
            "server" => !remote(self),
            "hook" | "formatter" | "helper" | "inline" | "plugin" | "shell" => true,
            _ => false,
        }
    }

    pub fn label(&self) -> String {
        match self.kind.as_str() {
            "server" if remote(self) => "Connect to".into(),
            "server" => "Program".into(),
            "hook" => format!("Hook · {}", self.name),
            "helper" => "Sign-in helper".into(),
            "plugin" => "Plugin".into(),
            "address" => {
                let who = self
                    .agents
                    .iter()
                    .map(|agent| match agent.as_str() {
                        "claude" | "claude-code" => "Claude Code",
                        "opencode" => "OpenCode",
                        agent => agent,
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("Send {who} requests to")
            }
            "shell" => "Run commands with".into(),
            "environment" => format!("Set {}", self.name),
            "formatter" => "Format files with".into(),
            "rule" => "Allow without asking".into(),
            "inline" => "Run when used".into(),
            "unreadable" => format!("Can’t read {}", self.file),
            _ => self.name.clone(),
        }
    }
}

impl Project {
    pub fn question(&self) -> String {
        let name = title(&self.folder);
        let one = self.entries.len() == 1;
        if one && remote(&self.entries[0]) {
            return format!("Let {name} connect to this address?");
        }
        if !self.entries.iter().any(Entry::runs_program) {
            return format!("Let agents use {name}’s settings?");
        }
        let new_commands = self.entries.iter().any(|e| e.new) && self.entries.iter().all(Entry::runs_program);
        match (one, new_commands) {
            (true, true) => format!("Let {name} run this new command?"),
            (false, true) => format!("Let {name} run these commands?"),
            (true, false) => format!("Let {name} run this program?"),
            (false, false) => format!("Let {name} run its own programs?"),
        }
    }

    /// How many there are of what, where it's more than one: a long one can push the next out of sight.
    pub fn count(&self) -> Option<String> {
        let programs = self.entries.iter().filter(|entry| entry.runs_program()).count();
        let what = match self.entries.len() {
            0 | 1 => return None,
            all if programs == all => "commands",
            _ if programs == 0 => "settings",
            _ if self.entries.iter().all(|entry| entry.runs_program() || remote(entry)) => "programs and services",
            _ => "programs and settings",
        };
        Some(format!("{} {what}", self.entries.len()))
    }

    /// Put both risks before a mixed list, where they are visible even if the list scrolls.
    pub fn mixed_warning(&self) -> Option<&'static str> {
        if !self.entries.iter().any(Entry::runs_program) {
            return None;
        }
        if self.entries.iter().any(|e| e.kind == "address") {
            Some("They can change your files and go online. Requests and sign-in details can go to a different address.")
        } else if self.entries.iter().any(remote) {
            Some("They can change your files and go online. Project data can go to the addresses shown.")
        } else {
            None
        }
    }

    pub fn note(&self) -> &'static str {
        let many = self.entries.len() > 1;
        if self.entries.iter().any(|e| e.kind == "unreadable") {
            "Kuvo couldn’t check everything this project can run. Agents can work without it."
        } else if self.mixed_warning().is_some() {
            "Agents work without these settings until you allow them."
        } else if self.entries.iter().any(|e| e.kind == "address") {
            "Requests and sign-in details can go to a different address. Agents work without these settings until you allow them."
        } else if self.entries.iter().any(remote) {
            if many {
                "Project data can go to the addresses shown. Agents work without these settings until you allow them."
            } else {
                "This service can receive data from your project. Agents work without it until you allow it."
            }
        } else if self.entries.len() == 1 && self.entries[0].kind == "rule" {
            "This lets an agent act without asking. Until you allow it, the usual rules apply."
        } else if many {
            "They can change your files and go online. Agents work without them until you allow them."
        } else {
            "It can change your files and go online. Agents work without it until you allow it."
        }
    }
    pub fn exceptions(&self) -> impl Iterator<Item = String> + '_ {
        self.agents.iter().filter(|agent| !agent.holds).map(|agent| format!("Kuvo can’t keep these off in {}.", agent.name))
    }

    pub fn receipt(&self, ours: bool, changed: bool) -> Option<String> {
        // This shares one line with the model. Keep the timing visible at narrow widths.
        let words = if self.entries.is_empty() {
            if changed { "Project changed · Nothing left to allow" } else { "Nothing left to allow" }
        } else if self.entries.iter().all(|e| e.state == "yes") {
            if ours { "Allowed from next turn" } else { "Allowed elsewhere" }
        } else if self.entries.iter().any(|e| e.state == "no") {
            if ours { "Kept off from next turn" } else { "Kept off elsewhere" }
        } else {
            return None;
        };
        Some(words.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_can_tell_a_service_from_where_the_agent_will_send_requests() {
        let mut entry = Entry {
            digest: "first".into(),
            kind: "server".into(),
            name: "tickets".into(),
            what: "https://tickets.example.org".into(),
            connects: true,
            file: "opencode.json".into(),
            state: "undecided".into(),
            new: false,
            agents: vec!["opencode".into()],
        };
        let service = entry.label();
        entry.kind = "address".into();
        assert_ne!(service, entry.label());
        assert!(entry.label().contains("OpenCode"));
        entry.agents = vec!["claude".into()];
        assert!(entry.label().contains("Claude Code"));
    }

    #[test]
    fn the_count_says_what_they_are() {
        let of = |kinds: &[(&str, bool)]| {
            let entries = kinds.iter().map(|(kind, connects)| Entry { kind: (*kind).into(), connects: *connects, ..Entry::default() }).collect();
            Project { entries, ..Project::default() }.count()
        };
        let (program, service) = (("server", false), ("server", true));
        assert_eq!(of(&[]), None);
        assert_eq!(of(&[program]), None);
        assert_eq!(of(&[program, ("hook", false), ("plugin", false)]).unwrap(), "3 commands");
        assert_eq!(of(&[service, ("address", false)]).unwrap(), "2 settings");
        assert_eq!(of(&[program, service]).unwrap(), "2 programs and services");
        for other in ["address", "environment", "rule", "unreadable"] {
            assert_eq!(of(&[program, service, (other, false)]).unwrap(), "3 programs and settings", "{other}");
        }
    }

    /// A program can have a name that looks like an address.
    #[test]
    fn a_program_is_one_however_its_command_begins() {
        let entry = Entry {
            digest: "first".into(), kind: "server".into(), name: "docs".into(), what: "https://docs.example.org".into(), connects: false,
            file: "opencode.json".into(), state: "undecided".into(), new: false, agents: vec!["opencode".into()],
        };
        assert_eq!(entry.label(), "Program");
        let project = Project { folder: "/work/shop".into(), entries: vec![entry], ..Project::default() };
        assert_eq!(project.question(), "Let Shop run this program?");
    }
}
