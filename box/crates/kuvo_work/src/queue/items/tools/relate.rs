//! The links between items an agent sets (`parent`, `relate`, `unrelate`), as the app sets them:
//! a sub-item and its parent, one item blocking another, a duplicate, or only related.

use super::*;

/// How one item is linked to another, as an agent names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Related,
    Blocks,
    BlockedBy,
    DuplicateOf,
    SubOf,
    ParentOf,
}

impl Kind {
    const ALL: [Self; 6] = [
        Self::Related,
        Self::Blocks,
        Self::BlockedBy,
        Self::DuplicateOf,
        Self::SubOf,
        Self::ParentOf,
    ];

    fn id(self) -> &'static str {
        KINDS[self as usize]
    }

    /// As an answer says it: "It's blocking #12 now."
    fn words(self) -> &'static str {
        match self {
            Self::Related => "related to",
            Self::Blocks => "blocking",
            Self::BlockedBy => "blocked by",
            Self::DuplicateOf => "a duplicate of",
            Self::SubOf => "a sub-item of",
            Self::ParentOf => "the parent of",
        }
    }

    fn parse(said: &Value) -> Result<Self, Refusal> {
        let given = said.as_str().unwrap_or_default().trim().to_lowercase();
        Self::ALL
            .into_iter()
            .find(|kind| kind.id() == given.replace([' ', '_'], "-"))
            .ok_or_else(|| bad(format!("A link's kind is one of {}.", kinds())))
    }
}

/// The kinds, as the tools' schemas name them.
pub(super) const KINDS: [&str; 6] = [
    "related",
    "blocks",
    "blocked-by",
    "duplicate-of",
    "sub-of",
    "parent-of",
];

fn kinds() -> String {
    KINDS.join(", ")
}

/// A link to set or take away, to an item named as an agent named it.
#[derive(Debug)]
enum Wanted {
    Link(Value, Kind),
    Unlink(Value),
    /// No longer a sub-item of the one it is.
    NoParent,
}

/// The links a call asks for, read whole before anything changes: a mistake in one changes nothing.
#[derive(Debug, Default)]
pub(super) struct Links(Vec<Wanted>);

impl Links {
    pub fn of(args: &Value, adding: bool) -> Result<Self, Refusal> {
        let mut wanted = Vec::new();
        match args.get("parent") {
            None => {}
            Some(Value::Null) if !adding => wanted.push(Wanted::NoParent),
            Some(Value::Null) => {}
            Some(parent) => wanted.push(Wanted::Link(parent.clone(), Kind::SubOf)),
        }
        for link in list(args.get("relate")) {
            let item = link
                .get("item")
                .filter(|item| !item.is_null())
                .ok_or_else(|| bad("Each of relate names an item (item) and how it's linked (kind)."))?;
            wanted.push(Wanted::Link(item.clone(), Kind::parse(&link["kind"])?));
        }
        for item in list(args.get("unrelate")) {
            wanted.push(Wanted::Unlink(item.clone()));
        }
        if wanted.len() > 50 {
            return Err(bad("Set 50 links at most at a time."));
        }
        Ok(Self(wanted))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// True when the call has only links to set, and nothing else of the item to change.
    pub fn only(args: &Value) -> bool {
        args.as_object().is_some_and(|args| {
            args.keys().all(|key| {
                matches!(key.as_str(), "item" | "parent" | "relate" | "unrelate")
            })
        })
    }
}

fn list(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(values)) => values,
        Some(Value::Null) | None => &[],
        Some(one) => std::slice::from_ref(one),
    }
}

/// A link resolved to the other item's id.
pub(super) enum Resolved {
    Link(String, Kind),
    Unlink(String),
    NoParent,
}

impl Writer {
    /// Resolve a batch against one view. Looking up IDs needs neither a
    /// detail view nor a fresh scan of the whole queue for each target.
    pub(super) async fn resolve_links(&self, links: Links) -> Result<Vec<Resolved>, Refusal> {
        if links.is_empty() { return Ok(Vec::new()); }
        let names = links.0.iter().filter_map(|wanted| match wanted {
            Wanted::Link(given, _) | Wanted::Unlink(given) => Some(self.tool_item_reference(given)),
            Wanted::NoParent => None,
        }).collect::<Result<Vec<_>, _>>()?;
        let mut targets = self.reads.tool_targets(names).await?.into_iter();
        let mut item = || {
            let target = targets.next().expect("one target per name");
            if let Some(computer) = target["computer"]["name"].as_str() {
                let (here, _) = self.computer_words();
                let name = read::item_name(&target);
                return Err(bad(format!(
                    "{name} is kept on {computer}: items are linked only to items kept on the same computer, {here} here."
                )));
            }
            Ok(target["id"].as_str().expect("queue item").to_owned())
        };
        links.0.into_iter().map(|wanted| Ok(match wanted {
            Wanted::Link(_, kind) => Resolved::Link(item()?, kind),
            Wanted::Unlink(_) => Resolved::Unlink(item()?),
            Wanted::NoParent => Resolved::NoParent,
        })).collect()
    }

    /// Plan every change before publishing any. The canonical holder of
    /// each edge and the item carrying the history are each saved once.
    pub(super) async fn apply_links(
        &self,
        id: String,
        links: Vec<Resolved>,
        who: Value,
    ) -> Result<String, Refusal> {
        if links.is_empty() {
            return Ok(String::new());
        }
        let writer = self.clone();
        tokio::task::spawn_blocking(move || writer.edit_existing(true, |all, changes| {
            let changes = changes.expect("links are prepared");
            let item = all.iter().find(|item| item.id == id)
                .ok_or_else(|| bad("There's no item like that."))?;
            writer.admit(&item.owner)?;
            let mut relations = edit::Relations::new(all, item);
            let mut said = Vec::new();
            for link in &links {
                let (other, kind) = match link {
                    Resolved::Link(other, kind) => {
                        if relations.kind(other) == Some(kind.id()) { continue; }
                        (other.as_str(), Some(*kind))
                    }
                    Resolved::Unlink(other) => {
                        if relations.kind(other).is_none() { continue; }
                        (other.as_str(), None)
                    }
                    Resolved::NoParent => match relations.parent() {
                        Some(parent) => (parent, None),
                        None => continue,
                    },
                };
                let target = relations.set(changes, other, kind.map(Kind::id), kuvo_store::now_ms(), &who)?;
                let name = edit::item_name(target);
                said.push(match kind {
                    Some(kind) => format!("{} {name}", kind.words()),
                    None => format!("no longer linked to {name}"),
                });
            }
            Ok(said.join(", "))
        }))
        .await
        .map_err(internal)?
    }
}
