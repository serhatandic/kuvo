//! What a conversation is called: the title its newest record has. A rename writes that one record
//! again, and the other computers get that one; the others keep the title they were written with.
//! (Each record once took the new title: a rename wrote and sent all of a long conversation's.)
//! Which one is newest leaves out a turn's record hidden by its calls' records: it goes when
//! they're folded.
use super::*;

/// The newest record of the conversation `session` (an SQL expression), among those `also` lets.
fn newest(columns: &str, session: &str, also: &str) -> String {
    format!(
        "SELECT {columns} FROM event e WHERE e.session={session} {also}
         AND NOT EXISTS(SELECT 1 FROM event call WHERE call.supersedes=e.key) ORDER BY e.at DESC,e.key DESC LIMIT 1"
    )
}

/// The titles of these conversations, by the records of `computers`. `rollups` as in
/// `rollup::records`.
pub(super) fn titles<'a>(
    db: &Connection,
    sessions: impl Iterator<Item = &'a str>,
    computers: &[String],
    rollups: bool,
) -> Result<BTreeMap<String, String>> {
    read_titles(db, sessions, computers, rollups, true)
}

/// A peer may see only the title a usage record would carry.
pub(super) fn record_titles<'a>(
    db: &Connection,
    sessions: impl Iterator<Item = &'a str>,
    computers: &[String],
    rollups: bool,
) -> Result<BTreeMap<String, String>> {
    read_titles(db, sessions, computers, rollups, false)
}

fn read_titles<'a>(
    db: &Connection,
    sessions: impl Iterator<Item = &'a str>,
    computers: &[String],
    rollups: bool,
    local: bool,
) -> Result<BTreeMap<String, String>> {
    let within = "AND title IS NOT NULL AND computer IN (SELECT value FROM json_each(?2))";
    let record = newest("e.title", "asked.value", within);
    let rollup = if rollups {
        format!("(SELECT title FROM insight_rollup WHERE session=asked.value {within} ORDER BY last DESC,rowid DESC LIMIT 1)")
    } else {
        "NULL".into()
    };
    // A move can bring the conversation here before its old computer sends
    // any records. Its local title takes precedence even when the old page
    // arrives later. A missing or unreadable checkpoint leaves the fallback.
    let mut query = db.prepare(&format!(
        "SELECT asked.value,COALESCE(
            (SELECT CASE WHEN json_valid(body) THEN json_extract(body,'$.title') END
             FROM state WHERE ?4 AND key=?3 || asked.value),({record}),{rollup})
         FROM json_each(?1) AS asked"
    ))?;
    let asked = params![
        serde_json::to_string(&sessions.collect::<Vec<_>>())?,
        serde_json::to_string(computers)?,
        scan::CHECKPOINTS, local
    ];
    let rows = query.query_map(asked, |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?)))?;
    let mut titles = BTreeMap::new();
    for row in rows {
        if let (session, Some(title)) = row? {
            titles.insert(session, title);
        }
    }
    Ok(titles)
}

/// The name a bot's newest record has: for one that's nowhere now.
pub(super) fn bot_name(db: &Connection, bot: &str, rollups: bool) -> Result<Option<String>> {
    let kept = db
        .prepare_cached("SELECT bot_name FROM event WHERE bot=? AND bot_name IS NOT NULL ORDER BY at DESC,key DESC LIMIT 1")?
        .query_row([bot], |r| r.get(0))
        .optional()?;
    if kept.is_some() || !rollups {
        return Ok(kept);
    }
    Ok(db
        .prepare_cached("SELECT bot_name FROM insight_rollup WHERE bot=? AND bot_name IS NOT NULL ORDER BY last DESC,rowid DESC LIMIT 1")?
        .query_row([bot], |r| r.get(0))
        .optional()?)
}

/// Whether a record read again says the same as `before`, the names it was written with aside.
pub(super) fn same_but_names(before: &str, body: &Value) -> bool {
    let plain = |mut body: Value| {
        if let Some(fields) = body.as_object_mut() {
            fields.remove("title");
            fields.remove("botName");
        }
        body
    };
    serde_json::from_str(before).is_ok_and(|before| plain(before) == plain(body.clone()))
}

/// Notes what the conversation is called now, if its newest record says something else.
pub(super) fn rename(db: &Connection, seq: &mut u64, session: &str, title: &str) -> Result<()> {
    let columns = format!("e.key,e.supersedes,e.title,{}", body_columns("e"));
    let found = db
        .prepare_cached(&newest(&columns, "?1", ""))?
        .query_row([session], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .optional()?;
    let Some((key, hidden, said)) = found else {
        // (All of it is folded.)
        db.prepare_cached(
            "UPDATE insight_rollup SET title=?2 WHERE title IS NOT ?2 AND rowid=
             (SELECT rowid FROM insight_rollup WHERE session=?1 ORDER BY last DESC,rowid DESC LIMIT 1)",
        )?
        .execute(params![session, title])?;
        return Ok(());
    };
    if said.as_deref() == Some(title) {
        return Ok(());
    }
    // (And the turn it's a call of: a call of it that comes late takes its title from there.)
    for key in std::iter::once(key).chain(hidden) {
        let record = db
            .prepare_cached(&format!("SELECT seq,{} FROM event WHERE key=?", body_columns("event")))?
            .query_row([&key], |r| {
                Ok((r.get::<_, Option<u64>>(0)?, r.get::<_, String>(1)?, slim::Mirror::read(r, 2)?))
            })
            .optional()?;
        let Some((before, kept, mut mirror)) = record else {
            continue;
        };
        let mut body: Value = serde_json::from_str(&slim::full(&kept, &mirror))?;
        body["title"] = json!(title);
        mirror.set("title", Some(title));
        let kept = slim::slim(&serde_json::to_string(&body)?, &mirror);
        // (One without a number is another computer's: that one tells the others.)
        let revision = before.map(|_| {
            *seq += 1;
            *seq
        });
        db.prepare_cached("UPDATE event SET seq=?2,title=?3,body=?4 WHERE key=?1")?
            .execute(params![key, revision, title, kept])?;
    }
    Ok(())
}
