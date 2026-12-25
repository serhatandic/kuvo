// What a computer already did, as it's saved (`done` in `run/messages/messages.db`): what a scenario
// finds there, or changes while Kuvo is off.
import { existsSync } from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

export const messagesFile = home => path.join(home, "run", "messages", "messages.db");
function use(home, readOnly, work) {
  const db = new DatabaseSync(messagesFile(home), { readOnly, timeout: 10000 });
  try { return work(db); } finally { db.close(); }
}

/** `{digest, progress, answer, at}` of a tool call (`tool`) or another computer's call (`call`). */
export function doneRow(home, kind, id) {
  if (!existsSync(messagesFile(home))) return undefined;
  const row = use(home, true, db => db.prepare("PRAGMA user_version").get().user_version &&
    db.prepare("SELECT digest, progress, answer, at FROM done WHERE kind = ? AND id = ?").get(kind, id));
  return row ? { ...row, progress: JSON.parse(row.progress ?? "null"), answer: JSON.parse(row.answer ?? "null") } : undefined;
}
/** Every one of a kind, as `doneRow` gives it. */
export const doneRows = (home, kind) => existsSync(messagesFile(home)) ? use(home, true, db => db.prepare("PRAGMA user_version").get().user_version
  ? db.prepare("SELECT id FROM done WHERE kind = ? ORDER BY id").all(kind) : []).map(({ id }) => ({ id, ...doneRow(home, kind, id) })) : [];
export const setProgress = (home, kind, id, progress) =>
  use(home, false, db => db.prepare("UPDATE done SET progress = ? WHERE kind = ? AND id = ?").run(JSON.stringify(progress), kind, id));
/** As a newer Kuvo leaves it: this one can't write to it. */
export const madeByNewer = home => use(home, false, db => db.exec("PRAGMA user_version = 99"));
export const madeByThis = home => use(home, false, db => db.exec("PRAGMA user_version = 1"));
/** Every row there is, as one text. */
export const allDone = home => JSON.stringify(use(home, true, db => db.prepare("SELECT * FROM done").all()));
