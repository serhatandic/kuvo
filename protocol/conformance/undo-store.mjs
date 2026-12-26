// What a conversation notes for Undo of each message's files (or a bot's memory), as it's saved:
// rows of its `messages-v1.sqlite`. A computer on 0.8.0-beta.104 or before, or with an update on
// trial, has them in `agent.json`: those are read and written the same way.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

function rows(folder, use) {
  const file = path.join(folder, "messages-v1.sqlite");
  if (!existsSync(file)) return;
  const db = new DatabaseSync(file, { timeout: 10000 });
  try {
    if (db.prepare("PRAGMA user_version").get().user_version >= 2) return use(db);
  } finally { db.close(); }
}

const agentOf = folder => JSON.parse(readFileSync(path.join(folder, "agent.json"), "utf8"));

/** Every note about the project's `files`, or a bot's `memory`, by its message. `folder` is the
 *  conversation's own (`agents/sessions/ses_…`). */
export function undoNotes(folder, about = "files") {
  const kept = rows(folder, db => Object.fromEntries(db.prepare("SELECT message, note FROM undo_note WHERE about=?").all(about).map(row => [row.message, JSON.parse(row.note)])));
  if (kept) return kept;
  const agent = agentOf(folder);
  return (about === "files" ? agent.snapshots : agent.memoryNotes?.turns) ?? {};
}

/** Whether the note of `message` says what its turn changed: that's kept a moment after its end. */
export function undoNoted(folder, message, about = "files") {
  try { return Array.isArray(undoNotes(folder, about)[message]?.files); } catch { return false; }
}

/** Changes the note of `message` about the files, for a conversation nobody saves meanwhile. */
export function changeUndoNote(folder, message, change) {
  const note = undoNotes(folder)[message];
  change(note);
  const saved = rows(folder, db => {
    db.prepare("UPDATE undo_note SET note=?, at=?, unfinished=? WHERE about='files' AND message=?")
      .run(JSON.stringify(note), note.at ?? null, note.files || note.failed ? null : 1, message);
    return true;
  });
  if (saved) return;
  const agent = agentOf(folder);
  agent.snapshots[message] = note;
  writeFileSync(path.join(folder, "agent.json"), JSON.stringify(agent));
}

/** Puts all of them back where 0.8.0-beta.104 kept them, and out of the rows. */
export function keepUndoNotesInAgent(folder) {
  const agent = agentOf(folder);
  agent.snapshots = undoNotes(folder);
  rows(folder, db => db.exec("DELETE FROM undo_note"));
  writeFileSync(path.join(folder, "agent.json"), JSON.stringify(agent));
}

/** None is left, as after an Edit that got that far. */
export function forgetUndoNotes(folder) {
  rows(folder, db => db.exec("DELETE FROM undo_note"));
  const agent = agentOf(folder);
  agent.snapshots = {};
  writeFileSync(path.join(folder, "agent.json"), JSON.stringify(agent));
}
