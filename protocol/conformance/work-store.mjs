// What a computer keeps of its work (`run/work/work.db`), as a scenario finds it or changes it.
import { existsSync } from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

const MADE = 1;

/** The list in `table`, as Kuvo reads it; none where nothing is kept yet. */
export function savedWork(home, table) {
  const file = path.join(home, "run", "work", "work.db");
  if (!existsSync(file)) return undefined;
  const db = new DatabaseSync(file, { readOnly: true, timeout: 10000 });
  try {
    // (Kuvo makes the file a moment before its tables.)
    if (db.prepare("PRAGMA user_version").get().user_version < MADE) return undefined;
    const rows = db.prepare(`SELECT part, key, json FROM ${table} ORDER BY part, place, key`).all();
    if (!rows.length) return undefined;
    const kept = {};
    for (const { part, key, json } of rows) {
      if (part === "") kept[key] = JSON.parse(json);
      else if (Array.isArray(kept[part])) kept[part].push(JSON.parse(json));
      else kept[part][key] = JSON.parse(json);
    }
    return kept;
  } finally { db.close(); }
}

/** The conversations in the saved list, each as its row's text; none before it's made. */
export function savedSessions(home) {
  const file = path.join(home, "run", "lists", "sessions-v2.sqlite");
  if (!existsSync(file)) return {};
  const db = new DatabaseSync(file, { readOnly: true, timeout: 10000 });
  try {
    if (!db.prepare("SELECT 1 FROM sqlite_master WHERE name = 'sessions'").get()) return {};
    return Object.fromEntries(db.prepare("SELECT id, facts FROM sessions ORDER BY id").all().map(({ id, facts }) => [id, facts]));
  } finally { db.close(); }
}

/** One row of a list, as a scenario has it. A running Kuvo reads it when it next looks. */
export function putWork(home, table, part, key, value) {
  const db = new DatabaseSync(path.join(home, "run", "work", "work.db"), { timeout: 10000 });
  try {
    db.prepare(`INSERT INTO ${table} (part, key, place, json) VALUES (?, ?, 0, ?) ON CONFLICT (part, key) DO UPDATE SET json = excluded.json`)
    .run(part, key, JSON.stringify(value));
  } finally { db.close(); }
}

/** What each session's starter was told of it. */
export const savedTold = home => savedWork(home, "told");

/** The worktrees Kuvo made there: those there, put away and handed over. */
export const savedWorktrees = home => savedWork(home, "worktree");
