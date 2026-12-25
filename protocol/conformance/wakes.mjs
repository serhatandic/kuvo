// A computer's wake-ups and watches as they're saved, for scenarios to read, and to set as time or a
// crash left them. (A home no box ran in yet is given the older files instead, which it takes in.)
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { readJSON } from "./adapter.mjs";

const file = home => path.join(home, "wakes/wakes.db");

function opened(home, options, use) {
  const db = new DatabaseSync(file(home), { timeout: 5000, ...options });
  try { return use(db); } finally { db.close(); }
}

/** Whether a box ran in `home`: from then on the database has them. */
export const hasWakes = home => fs.existsSync(file(home));

/** What the bot or conversation `id` has: its hold, where it works, and its wake-ups, watches and what was last sent. */
export function wakesOf(home, id) {
  const none = { there: false, hold: null, directory: "", wakes: [], watches: [], sent: [] };
  if (!hasWakes(home)) return none;
  return opened(home, { readOnly: true }, db => {
    const rows = table => db.prepare(`SELECT * FROM ${table} WHERE place = ? ORDER BY letters`).all(id);
    const place = db.prepare("SELECT * FROM place WHERE id = ?").get(id);
    if (!place) return none;
    return { there: true, hold: place.hold, directory: place.directory, wakes: rows("wake"), watches: rows("watch").map(row => ({ ...row, reading: JSON.parse(row.reading) })), sent: rows("sent") };
  });
}

/** As `wakesOf`, of what went along in a folder: a deleted bot's in the trash. */
export function carriedIn(folder) {
  const { place, wakes = [], watches = [], sent = [] } = readJSON(path.join(folder, "wakes.json"));
  return { there: true, hold: place.hold ?? null, directory: place.directory, wakes, watches, sent };
}

/** Sets a wake-up by its name, a watch or the hold of `id`, in a home a box ran in. One that runs looks again. */
export function setWakes(home, id, { hold, wakes = {}, watches = {}, unsent = [] }) {
  opened(home, {}, db => {
    db.exec("BEGIN IMMEDIATE");
    const session = id.startsWith("ses_") ? id : null;
    db.prepare("INSERT OR IGNORE INTO place (id, session, directory) VALUES (?, ?, ?)").run(id, session, session ? home : "");
    if (hold !== undefined) db.prepare("UPDATE place SET hold = ? WHERE id = ?").run(hold, id);
    for (const [name, note] of Object.entries(wakes)) {
      const [due, letters, repeat] = name.split("-");
      db.prepare("INSERT OR REPLACE INTO wake (place, letters, name, due, repeat, note, made) VALUES (?, ?, ?, ?, ?, ?, 1)")
        .run(id, letters, name, Number(due), repeat ?? null, note);
    }
    for (const [letters, { every = "5m", check, note = "", next = 0, reading = {} }] of Object.entries(watches)) {
      db.prepare("INSERT OR REPLACE INTO watch (place, letters, every, checks, note, next, reading) VALUES (?, ?, ?, ?, ?, ?, ?)")
        .run(id, letters, every, check, note, next, JSON.stringify(reading));
    }
    for (const letters of unsent) db.prepare("DELETE FROM sent WHERE place = ? AND letters = ?").run(id, letters);
    db.exec("COMMIT");
  });
  const nudge = path.join(home, "bots", ".looked");
  fs.mkdirSync(nudge, { recursive: true });
  fs.rmdirSync(nudge);
}
