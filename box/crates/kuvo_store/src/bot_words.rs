//! What a bot is told of who reads what it writes, wherever a turn the person didn't start begins:
//! the same words for every agent and model.

/// The last line of a wake-up's note that the bot set for itself, not for the person. It stands in
/// the note, which goes wherever the wake-up does.
pub const FOR_ITSELF: &str = "(Set for yourself, not for the user.)";

/// `note`, for a wake-up of the bot's own.
pub fn of_its_own(note: &str) -> String {
    format!("{}\n\n{FOR_ITSELF}", note.trim_end())
}

/// `note` as it was set.
pub fn as_set(note: &str) -> std::borrow::Cow<'_, str> {
    if for_itself(note) { note.replace(FOR_ITSELF, "").trim_end().to_owned().into() } else { note.into() }
}

pub fn for_itself(note: &str) -> bool {
    note.contains(FOR_ITSELF)
}

/// What a bot is told with what came to it without the person. `owed`: what it says to it is for
/// them (`bot_turns::owed`).
pub fn who_reads(owed: bool) -> &'static str {
    if owed {
        "[Your last message goes to the user: write it for them.]"
    } else {
        "[The user doesn't see this or your reply. If something is wrong, is theirs to decide or do, or is the result they're waiting for, or if you've started sessions or handed out work, begin that message with [for you]: they get only that. What you're about to do or are doing yourself, and a step that went well, are none of these: end in a few words.]"
    }
}
