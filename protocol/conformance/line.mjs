// What waits in a conversation, as its computer keeps it (`run/messages/messages.db`): in the box's
// queue, and in its agent's line.
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { write } from "./adapter.mjs";

const file = home => path.join(home, "run/messages/messages.db");

function within(home, use) {
  const db = new DatabaseSync(file(home));
  try {
    db.exec("PRAGMA busy_timeout = 5000");
    return use(db);
  } finally { db.close(); }
}

const placed = (db, session, queue) => db.prepare("SELECT input FROM message WHERE session = ? AND place IS NOT NULL AND (state = 'kept') = ? ORDER BY place")
  .all(session, Number(queue)).map(row => JSON.parse(row.input));

function put(db, session, state, inputs) {
  db.prepare("DELETE FROM message WHERE session = ? AND (state = 'kept') = ?").run(session, Number(state === "kept"));
  for (const [place, [id, input]] of inputs.entries()) {
    db.prepare("INSERT INTO message (session, id, state, place, input, at) VALUES (?, ?, ?, ?, ?, 1)").run(session, id, state, place, JSON.stringify(input));
  }
}

const whole = (db, session, column, json) =>
  db.prepare(`INSERT INTO line (session, ${column}) VALUES (?1, ?2) ON CONFLICT (session) DO UPDATE SET ${column} = ?2`).run(session, JSON.stringify(json));

/** The messages that wait in `session`'s line, in their order. */
export const savedLine = (home, session) => fs.existsSync(file(home)) ? within(home, db => placed(db, session, false)) : [];

/** Makes `inputs` what waits in `session`'s line: a record as Kuvo left it, or a damaged one. */
export const saveLine = (home, session, inputs, line = {}) => within(home, db => {
  db.exec("BEGIN IMMEDIATE");
  put(db, session, "waiting", inputs.map((input, place) => [input?.id ?? `msg_damaged${place}`, input]));
  whole(db, session, "line", line);
  db.exec("COMMIT");
});

/** The box's queue of `session`, with each message it keeps (`message`: what goes to its agent). */
export const savedQueue = (home, session) => fs.existsSync(file(home)) ? within(home, db => {
  const queue = db.prepare("SELECT queue FROM line WHERE session = ? AND queue IS NOT NULL").get(session);
  return queue && { ...JSON.parse(queue.queue), waiting: placed(db, session, true).map(({ shown, message }) => ({ ...shown, message })) };
}) : undefined;

/** What's known of each message offered here (`kind`: "draft" or "send"). */
export const receipts = (home, kind) => fs.existsSync(file(home)) ? within(home, db =>
  db.prepare("SELECT id, digest, progress, answer FROM done WHERE kind = ?").all(kind)
    .map(row => ({ ...row, progress: JSON.parse(row.progress), answer: JSON.parse(row.answer) }))) : [];

/** Has the messages `where` picks unreadable, until what's returned is called. */
export function breakMessages(home, where, ...values) {
  const rows = within(home, db => {
    const rows = db.prepare(`SELECT rowid AS row, input FROM message WHERE ${where}`).all(...values);
    db.prepare(`UPDATE message SET input = 'not a message' WHERE ${where}`).run(...values);
    return rows;
  });
  return () => within(home, db => rows.forEach(({ row, input }) => db.prepare("UPDATE message SET input = ? WHERE rowid = ?").run(input, row)));
}

/** No message can be read or saved until what's returned is called. */
export function hideMessages(home) {
  within(home, db => db.exec("ALTER TABLE message RENAME TO message_hidden"));
  return () => within(home, db => db.exec("ALTER TABLE message_hidden RENAME TO message"));
}

/** Keeps the box from saving any message until what's returned is called. */
export function holdMessages(home) {
  const db = new DatabaseSync(file(home));
  db.exec("PRAGMA busy_timeout = 5000; BEGIN IMMEDIATE");
  return () => { db.exec("ROLLBACK"); db.close(); };
}

/** Makes `queue` that, before Kuvo's first start too. */
export function saveQueue(home, session, { waiting = [], ...queue }) {
  const rows = waiting.map(({ message, ...row }) => [{ files: [], at: 1, ...row }, { id: row.id, text: row.text, delivery: "queue", ...message }]);
  if (fs.existsSync(file(home))) {
    return within(home, db => {
      db.exec("BEGIN IMMEDIATE");
      put(db, session, "kept", rows.map(([shown, message]) => [shown.id, { shown, message }]));
      whole(db, session, "queue", queue);
      db.exec("COMMIT");
    });
  }
  // (BETA ONLY: as a beta kept it. What makes the database here takes this one's place.)
  const index = path.join(home, "run/queues.json");
  const queues = fs.existsSync(index) ? JSON.parse(fs.readFileSync(index, "utf8")) : {};
  for (const [row, message] of rows) write(path.join(home, "run/waiting", row.id + ".json"), JSON.stringify(message));
  write(index, JSON.stringify({ ...queues, [session]: { ...queue, waiting: rows.map(([row]) => row) } }));
}
