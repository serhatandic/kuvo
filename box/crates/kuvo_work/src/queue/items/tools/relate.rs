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
    /// Finds every item the links name, on this computer, before anything changes.
    pub(super) async fn resolve_links(&self, links: Links) -> Result<Vec<Resolved>, Refusal> {
        let mut resolved = Vec::with_capacity(links.0.len());
        for wanted in links.0 {
            let item = |given: &Value| {
                let given = given.clone();
                async move {
                    let reference = self.tool_item_reference(&given)?;
                    let answer = self.reads.item_for_tool(reference).await?;
                    let target = &answer["item"];
                    let name = read::item_name(target);
                    if let Some(computer) = target["computer"]["name"].as_str() {
                        let (here, _) = self.computer_words();
                        return Err(bad(format!(
                            "{name} is kept on {computer}: items are linked only to items kept on the same computer, {here} here."
                        )));
                    }
                    Ok::<_, Refusal>(target["id"].as_str().unwrap_or_default().to_owned())
                }
            };
            resolved.push(match wanted {
                Wanted::Link(given, kind) => Resolved::Link(item(&given).await?, kind),
                Wanted::Unlink(given) => Resolved::Unlink(item(&given).await?),
                Wanted::NoParent => Resolved::NoParent,
            });
        }
        Ok(resolved)
    }

    /// Sets the links on `id` as the agent asked, each as the app sets it; one already so is left.
    /// What changed, in words (empty: nothing).
    pub(super) async fn apply_links(
        &self,
        id: String,
        links: Vec<Resolved>,
        who: Value,
    ) -> Result<String, Refusal> {
        if links.is_empty() {
            return Ok(String::new());
        }
        let guard = self.lock().await?;
        let writer = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let mut said = Vec::new();
            for link in links {
                let now = Timestamp::now().as_millisecond();
                let (all, compaction) = writer.changes(now)?;
                let item = all
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or_else(|| bad("There's no item like that."))?;
                let current = |other: &str| {
                    crate::queue::refs::relations(item, &all, &[])
                        .into_iter()
                        .find(|link| link["id"] == other && link["kind"] != "mentions" && link["kind"] != "mentioned-in")
                        .and_then(|link| link["kind"].as_str().map(str::to_owned))
                };
                let (other, kind) = match link {
                    Resolved::Link(other, kind) => {
                        if current(&other).as_deref() == Some(kind.id()) {
                            compaction.finish(&writer, now)?;
                            continue;
                        }
                        (other, Some(kind))
                    }
                    Resolved::Unlink(other) => {
                        if current(&other).is_none() {
                            compaction.finish(&writer, now)?;
                            continue;
                        }
                        (other, None)
                    }
                    Resolved::NoParent => match crate::queue::refs::parent(&id, &all) {
                        Some(parent) => (parent.id.clone(), None),
                        None => {
                            compaction.finish(&writer, now)?;
                            continue;
                        }
                    },
                };
                let people = Assignees::read(&writer.store);
                let directive = json!({"item": other, "kind": kind.map(Kind::id)});
                writer.relate(&all, item, &directive, now, &people, &who)?;
                let name = all
                    .iter()
                    .find(|each| each.id == other)
                    .map(|each| read::item_name(&Value::Object(each.saved.clone())))
                    .unwrap_or(other);
                said.push(match kind {
                    Some(kind) => format!("{} {name}", kind.words()),
                    None => format!("no longer linked to {name}"),
                });
                compaction.finish(&writer, now)?;
            }
            writer.retell.again();
            Ok(said.join(", "))
        })
        .await
        .map_err(internal)?
    }
}
