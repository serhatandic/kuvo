//! How a session's rows stand to each other: what comes under each, and the replies they make. Every
//! frame draws by it, so it's worked out once and kept until a row, what's open or what a row shows
//! changes: a turn can be thousands of rows long.
use super::*;

/// (Of a bot's chat, whose rows stand by [`entries::BotRow`], only the first two and the last.)
pub(super) struct Standing {
    /// What's under each row.
    pub(super) nexts: Vec<entries::Next>,
    /// The last row of the reply each is in.
    pub(super) ends: Vec<Option<usize>>,
    pub(super) replies: Vec<Option<entries::Reply>>,
    /// The row with the step the conversation waits on you for.
    pub(super) waits_at: Option<usize>,
    /// Where the last answer ends. (The files it changed, or a status line, still belong to it.)
    pub(super) last_answer: Option<usize>,
}

/// The last one worked out, and what it was besides the rows.
#[derive(Default)]
pub(super) struct Kept {
    now: Option<(bool, bool, Rc<Standing>)>,
    made: usize,
}

impl Kept {
    /// A row changed, or what's open or shown in one.
    pub(super) fn forget(&mut self) {
        self.now = None;
    }
}

fn last_answer(rows: &[Entry], ends: &[Option<usize>]) -> Option<usize> {
    ends.iter().zip(rows).rev()
        .find(|(end, row)| end.is_some() || matches!(row, Entry::Message(_) | Entry::Working(_) | Entry::Outgoing { .. } | Entry::Group { .. }))
        .and_then(|(end, _)| *end)
}

impl ConversationView {
    /// How often a session's rows were gone through for this, for a test.
    #[doc(hidden)]
    pub fn standings_made(&self) -> usize {
        self.standing.made
    }

    /// A session's rows now. `live`: the line at the end says what goes on; `waits`: it waits on you.
    pub(super) fn session_standing(&mut self, live: bool, waits: bool) -> Rc<Standing> {
        if let Some((was_live, was_waiting, kept)) = &self.standing.now && (*was_live, *was_waiting) == (live, waits) {
            return kept.clone();
        }
        let rows = &self.entries;
        let waits_at = waits.then(|| entries::waits_at(rows)).flatten();
        let there: Vec<bool> = rows.iter().enumerate().map(|(ix, row)| self.shows_files(row) || entries::shows_line(row, &self.open, live, waits_at == Some(ix))).collect();
        let nexts = entries::session_rows(rows, |ix| there[ix]);
        let replies = entries::replies(rows, |ix| there[ix]);
        let ends: Vec<_> = replies.iter().map(|reply| reply.map(|reply| reply.end)).collect();
        let last_answer = last_answer(rows, &ends);
        let stand: Vec<_> = nexts.iter().map(|next| (false, *next)).collect();
        self.rows_stand(&stand);
        let made = Rc::new(Standing { nexts, ends, replies, waits_at, last_answer });
        self.standing.now = Some((live, waits, made.clone()));
        self.standing.made += 1;
        made
    }

    /// A bot's chat's rows now.
    pub(super) fn bot_standing(&mut self, rows: &[entries::BotRow]) -> Rc<Standing> {
        let stand: Vec<_> = rows.iter().map(|row| (row.footer.is_some(), row.next)).collect();
        self.rows_stand(&stand);
        let ends: Vec<_> = rows.iter().map(|row| row.end).collect();
        let last_answer = last_answer(&self.entries, &ends);
        Rc::new(Standing { nexts: rows.iter().map(|row| row.next).collect(), ends, replies: Vec::new(), waits_at: None, last_answer })
    }
}
