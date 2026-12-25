// What waits in a conversation, as its computer keeps it (`run/messages/messages.db`).
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

function withLine(home, use) {
  const db = new DatabaseSync(path.join(home, "run/messages/messages.db"));
  try {
    db.exec("PRAGMA busy_timeout = 5000");
    return use(db);
  } finally { db.close(); }
}

const kept = (db, session) => db.prepare("SELECT input FROM message WHERE session = ? AND place IS NOT NULL ORDER BY place").all(session).map(row => row.input);

/** The messages that wait in `session`, in their order. */
export const savedLine = (home, session) => fs.existsSync(path.join(home, "run/messages/messages.db"))
  ? withLine(home, db => kept(db, session).map(input => JSON.parse(input))) : [];

/** Makes `inputs` what waits in `session`: a record as Kuvo left it, or a damaged one. */
export const saveLine = (home, session, inputs, line = {}) => withLine(home, db => {
  db.exec("BEGIN IMMEDIATE");
  db.prepare("DELETE FROM message WHERE session = ?").run(session);
  for (const [place, input] of inputs.entries()) {
    db.prepare("INSERT INTO message (session, id, state, place, input, at) VALUES (?, ?, 'waiting', ?, ?, 1)")
      .run(session, input?.id ?? `msg_damaged${place}`, place, JSON.stringify(input));
  }
  db.prepare("INSERT OR REPLACE INTO line (session, json) VALUES (?, ?)").run(session, JSON.stringify(line));
  db.exec("COMMIT");
});
