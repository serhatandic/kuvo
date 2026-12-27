// What a computer keeps of another's (`run/peers/<key>/copies.db`), as a scenario finds it or makes it.
import { existsSync, mkdirSync } from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

const MADE = 1;
const fileOf = (home, key) => path.join(home, "run", "peers", key, "copies.db");

/** The copy `name` (`library`, `conversation/<session>`); none where nothing is kept yet. */
export function savedCopy(home, key, name) {
  const file = fileOf(home, key);
  if (!existsSync(file)) return null;
  const db = new DatabaseSync(file, { readOnly: true, timeout: 10000 });
  try {
    if (db.prepare("PRAGMA user_version").get().user_version < MADE) return null;
    const rows = db.prepare("SELECT part, key, json FROM line WHERE name = ? ORDER BY part, place, key").all(name);
    if (!rows.length) return null;
    const kept = {};
    for (const { part, key, json } of rows) {
      if (part === "") kept[key] = JSON.parse(json);
      else if (Array.isArray(kept[part])) kept[part].push(JSON.parse(json));
      else kept[part][key] = JSON.parse(json);
    }
    return kept;
  } finally { db.close(); }
}

/** Keeps `value` as that copy, before Kuvo starts. */
export function saveCopy(home, key, name, value) {
  const file = fileOf(home, key);
  mkdirSync(path.dirname(file), { recursive: true });
  const db = new DatabaseSync(file);
  try {
    db.exec(`PRAGMA journal_mode=WAL;
      CREATE TABLE IF NOT EXISTS copy (name TEXT PRIMARY KEY, came INTEGER NOT NULL) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS line (name TEXT NOT NULL, part TEXT NOT NULL, key TEXT NOT NULL, place INTEGER NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (name, part, key)) WITHOUT ROWID;
      PRAGMA user_version=${MADE};`);
    const row = db.prepare("INSERT INTO line (name, part, key, place, json) VALUES (?, ?, ?, ?, ?)");
    db.prepare("INSERT INTO copy (name, came) VALUES (?, ?)").run(name, Date.now());
    Object.entries(value).forEach(([field, kept], at) => {
      const list = kept && typeof kept === "object";
      row.run(name, "", field, at, list ? (Array.isArray(kept) ? "[]" : "{}") : JSON.stringify(kept));
      if (list) Object.entries(kept).forEach(([each, value], at) => row.run(name, field, Array.isArray(kept) ? String(at) : each, at, JSON.stringify(value)));
    });
  } finally { db.close(); }
}
