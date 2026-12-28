//! What an agent may do with a setting (its `settings_change` tool). Each page's rows and actions
//! are marked beside their definition; one without a mark asks the person. The box judges it from
//! the row. Only Requested values also depend on a verified request in Full Access. A mark never goes to a client, and no route or setting changes one.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Done at once, and said in the chat: easy to put back, and harmless.
    Does,
    /// A reversible value. Only a verified request from the person skips the card.
    Requested,
    /// Done once the person says so on a card: it adds something agents use, deletes, gives agents
    /// more power, or interrupts work.
    Asks,
    /// Done with another tool, named here, which asks where it has to: one way, not two.
    Elsewhere(&'static str),
    /// Never an agent's (secrets, money, the way in): why, and where the person does it.
    Never(&'static str),
}

/// A row (`action`: None, its value), or one of its actions. A `*` at the end is any ending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marked {
    pub row: &'static str,
    pub action: Option<&'static str>,
    pub mark: Mark,
}

pub const fn does(row: &'static str, action: Option<&'static str>) -> Marked {
    Marked { row, action, mark: Mark::Does }
}
pub const fn requested(row: &'static str) -> Marked {
    Marked { row, action: None, mark: Mark::Requested }
}
pub const fn asks(row: &'static str, action: Option<&'static str>) -> Marked {
    Marked { row, action, mark: Mark::Asks }
}
pub const fn elsewhere(row: &'static str, action: Option<&'static str>, tool: &'static str) -> Marked {
    Marked { row, action, mark: Mark::Elsewhere(tool) }
}
pub const fn never(row: &'static str, action: Option<&'static str>, why: &'static str) -> Marked {
    Marked { row, action, mark: Mark::Never(why) }
}

impl Marked {
    fn is(&self, row: &str, action: Option<&str>) -> bool {
        let named = |pattern: &str, id: &str| match pattern.strip_suffix('*') {
            Some(start) => id.starts_with(start),
            None => pattern == id,
        };
        named(self.row, row)
            && match (self.action, action) {
                (None, None) => true,
                (Some(pattern), Some(id)) => named(pattern, id),
                _ => false,
            }
    }
}

/// The mark of a page's row or action: the strictest that names it, and Asks where none does.
pub fn mark(marks: &[Marked], row: &str, action: Option<&str>) -> Mark {
    marks
        .iter()
        .filter(|marked| marked.is(row, action))
        .map(|marked| marked.mark)
        .max_by_key(|mark| match mark {
            Mark::Does => 0,
            Mark::Requested => 1,
            Mark::Asks => 2,
            Mark::Elsewhere(_) => 3,
            Mark::Never(_) => 4,
        })
        .unwrap_or(Mark::Asks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_or_action_without_a_mark_asks_and_the_strictest_mark_holds() {
        let marks = [does("zone", None), does("site-*", Some("check")), never("site-*", Some("sign-*"), "No."), does("*", Some("sign-in"))];
        assert_eq!(mark(&marks, "zone", None), Mark::Does);
        assert_eq!(mark(&marks, "zone", Some("reset")), Mark::Asks, "a row's mark isn't its actions'");
        assert_eq!(mark(&marks, "zones", None), Mark::Asks);
        assert_eq!(mark(&marks, "site-a", Some("check")), Mark::Does);
        assert_eq!(mark(&marks, "site-a", None), Mark::Asks);
        assert_eq!(mark(&marks, "site-a", Some("sign-in")), Mark::Never("No."));
        assert_eq!(mark(&[], "anything", None), Mark::Asks);
    }
}
