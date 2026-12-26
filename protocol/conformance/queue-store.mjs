// A computer's Work Queue as it's saved (`run/work-queue/queue.db`): what a scenario puts there
// before Kuvo starts, or finds after. Kuvo keeps what it read, so nothing here changes the queue of
// one that's running. A computer on 0.8.0-beta.103 or before keeps files there instead: those are
// read the same way, for the scenarios with a released version.
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

const source = new URL("../../box/crates/kuvo_store/src/work_queue.rs", import.meta.url);
const schema = () => readFileSync(source, "utf8").match(/db\.execute_batch\(\s*"([^"]+)"/)[1];

/** `root` is the computer's `run/work-queue` folder. */
function open(root, use) {
  mkdirSync(root, { recursive: true, mode: 0o700 });
  const db = new DatabaseSync(path.join(root, "queue.db"), { timeout: 10000 });
  try {
    if (db.prepare("PRAGMA user_version").get().user_version === 0) db.exec(schema() + "PRAGMA user_version = 1; PRAGMA journal_mode = WAL;");
    db.exec("BEGIN IMMEDIATE");
    const answer = use(db);
    db.exec("COMMIT");
    return answer;
  } finally { db.close(); }
}
function read(root, use, none) {
  const file = path.join(root, "queue.db");
  if (!existsSync(file)) return none;
  const db = new DatabaseSync(file, { readOnly: true, timeout: 10000 });
  // (Kuvo makes the file a moment before its tables.)
  try { return db.prepare("PRAGMA user_version").get().user_version === 0 ? none : use(db); } finally { db.close(); }
}

const older = root => !existsSync(path.join(root, "queue.db")) && existsSync(path.join(root, "model.json"));
const olderState = { copy: "copy/state.json", main: "main.json", moved: "moved.json", labels: "labels.json", numbers: "numbers.json", github: "seen.json" };
// (It moves files as it works: one gone while it's read is read as gone.)
const file = (...at) => {
  try { return JSON.parse(readFileSync(path.join(...at), "utf8")); }
  catch (error) { if (error.code === "ENOENT") return undefined; throw error; }
};
function olderItems(root, place) {
  const folder = path.join(root, place === "copy" ? "copy" : "", "queues");
  if (!existsSync(folder)) return [];
  return readdirSync(folder).filter(name => name.endsWith(".json")).sort().flatMap(name => {
    const [owner, item] = name.slice(0, -".json".length).split("~");
    if (item !== undefined && file(folder, owner + ".json")?.formatVersion !== 2) return [];
    return (file(folder, name)?.items ?? []).map(json => ({ owner, json }));
  });
}
/** Puts an owner's items on a computer that starts on a released version (and how far its copy goes). */
export function saveOlderItems(root, owner, items, { place = "own", mark } = {}) {
  const folder = path.join(root, place === "copy" ? "copy" : "");
  mkdirSync(path.join(folder, "queues"), { recursive: true, mode: 0o700 });
  writeFileSync(path.join(folder, "queues", owner + ".json"), JSON.stringify({ formatVersion: 1, owner, items }));
  if (mark) writeFileSync(path.join(folder, "state.json"), JSON.stringify({ formatVersion: 1, ...mark }));
}

export function putItem(root, owner, item, place = "own") {
  open(root, db => put(db, owner, item, place));
}
/** Items put there while Kuvo is off aren't in the main's count, so it counts on afresh and each copy is renewed. */
const uncounted = (db, place) => place === "own" && db.exec("UPDATE state SET json = json_remove(json, '$.check') WHERE name = 'main'");
function put(db, owner, item, place) {
  uncounted(db, place);
  db.prepare("INSERT OR REPLACE INTO item (place, id, owner, number, status, removed, json) VALUES (?, ?, ?, ?, ?, ?, ?)")
    .run(place, item.id, owner, item.number ?? null, item.status ?? null, item.removed ? 1 : 0, JSON.stringify(item));
}
/** `items` are all there is of `owner`'s. */
export function saveItems(root, owner, items, place = "own") {
  open(root, db => {
    uncounted(db, place);
    db.prepare("DELETE FROM item WHERE place = ? AND owner = ?").run(place, owner);
    for (const item of items) put(db, owner, item, place);
  });
}
/** Every item kept in `place`, each with whose queue it's in. */
export const savedRows = (root, place = "own") => older(root) ? olderItems(root, place)
  : read(root, db => db.prepare("SELECT owner, json FROM item WHERE place = ? ORDER BY owner, id").all(place)
    .map(row => ({ owner: row.owner, json: JSON.parse(row.json) })), []);
export const savedItems = (root, owner, place = "own") =>
  savedRows(root, place).filter(row => row.owner === owner).map(row => row.json);
/** Undefined: it isn't kept there, or, with `owner`, not in that queue. */
export const savedItem = (root, id, { owner, place = "own" } = {}) =>
  savedRows(root, place).find(row => row.json.id === id && (owner === undefined || row.owner === owner))?.json;
export function editItem(root, id, change, place = "own") {
  const { owner, json } = savedRows(root, place).find(row => row.json.id === id);
  change(json);
  putItem(root, owner, json, place);
}

export const savedState = (root, name) => older(root) ? file(root, olderState[name]) : read(root, db => {
  const row = db.prepare("SELECT json FROM state WHERE name = ?").get(name);
  return row && JSON.parse(row.json);
});
/** Undefined takes it out. */
export function saveState(root, name, value) {
  if (older(root)) return writeFileSync(path.join(root, olderState[name]), JSON.stringify(value));
  open(root, db => {
    if (value === undefined) db.prepare("DELETE FROM state WHERE name = ?").run(name);
    else db.prepare("INSERT OR REPLACE INTO state (name, json) VALUES (?, ?)").run(name, JSON.stringify(value));
  });
}

/** What waits, by ID: `[[id, record]]`. */
export const savedChanges = (root, kind) => read(root, db =>
  db.prepare("SELECT id, json FROM change WHERE kind = ? ORDER BY id").all(kind).map(row => [row.id, JSON.parse(row.json)]), []);
export function saveChange(root, kind, id, record) {
  open(root, db => {
    if (record === undefined) db.prepare("DELETE FROM change WHERE kind = ? AND id = ?").run(kind, id);
    else db.prepare("INSERT OR REPLACE INTO change (kind, id, json) VALUES (?, ?, ?)").run(kind, id, JSON.stringify(record));
  });
}
/** A change the main has made waits on a computer again, whose answer never came: it's known by the
 * change of the item, which came by itself. */
export function waitAgain(root, id, record) {
  const operation = record.act.name ? record.act.operation ?? record.shown.operation : id.replace("wqm_", "wqa_");
  const made = createHash("sha256").update(operation).digest().subarray(0, 8).toString("base64url");
  const item = read(root, db => db.prepare("SELECT item FROM made WHERE id = ?").get(made)?.item);
  if (!item) throw new Error("The main's change of " + id + " isn't here.");
  saveChange(root, "to-main", id, { ...record, shown: { ...record.shown, made: item } });
}

export const savedReceipts = (root, kind) => read(root, db => db.prepare("SELECT id FROM receipt WHERE kind = ?").all(kind).map(row => row.id), []);
export const savedReceipt = (root, kind, id) => read(root, db => {
  const row = db.prepare("SELECT digest, answer, at FROM receipt WHERE kind = ? AND id = ?").get(kind, id);
  return row && { digest: row.digest, answer: row.answer === null ? undefined : JSON.parse(row.answer), at: row.at };
});
export function saveReceipt(root, kind, id, receipt) {
  open(root, db => {
    if (!receipt) db.prepare("DELETE FROM receipt WHERE kind = ? AND id = ?").run(kind, id);
    else db.prepare("INSERT OR REPLACE INTO receipt (kind, id, digest, answer, at) VALUES (?, ?, ?, ?, ?)")
      .run(kind, id, receipt.digest, receipt.answer === undefined ? null : JSON.stringify(receipt.answer), receipt.at ?? null);
  });
}
/** What a running Kuvo can't save from now on: `when` says of which new rows (`NEW.id = 'x'`).
 * Returns what lets it save them again. */
export function refuseSaves(root, table, when = "1") {
  // Change the condition in the same transaction, with no gap for a waiting write.
  open(root, db => db.exec(`DROP TRIGGER IF EXISTS fixture_refuses; CREATE TRIGGER fixture_refuses BEFORE INSERT ON ${table} WHEN ${when} BEGIN SELECT RAISE(ABORT, 'The fixture refuses it'); END`));
  return () => open(root, db => db.exec("DROP TRIGGER fixture_refuses"));
}
/** Kuvo can't save anything there until what this returns is called. */
export function holdQueue(root) {
  const db = new DatabaseSync(path.join(root, "queue.db"), { timeout: 10000 });
  db.exec("BEGIN IMMEDIATE");
  return () => { db.exec("ROLLBACK"); db.close(); };
}
/** Another computer's request can't be told from one that never came. */
export const forgetActs = root => open(root, db => db.exec("DELETE FROM receipt WHERE kind = 'act'"));
/** The changes kept for computers that lack them, in order. */
export const savedSteps = root => read(root, db => db.prepare("SELECT json FROM step ORDER BY n").all().map(row => JSON.parse(row.json)), []);
/** As if so many changes came after them that they're no longer kept. */
export const forgetSteps = root => open(root, db => db.exec("DELETE FROM step"));
export const savedFence = (root, kind, id) => read(root, db => {
  const row = db.prepare("SELECT json FROM fence WHERE kind = ? AND id = ?").get(kind, id);
  return row && JSON.parse(row.json);
});

/** A backup that predates the final removal of this item. */
export const forgetDeletion = (root, id) => open(root, db => db.prepare("DELETE FROM fence WHERE kind = 'deleted' AND id = ?").run(id));
export const rememberDeletion = (root, id, value) => open(root, db =>
  db.prepare("INSERT OR REPLACE INTO fence (kind, id, json) VALUES ('deleted', ?, ?)").run(id, JSON.stringify(value)));
