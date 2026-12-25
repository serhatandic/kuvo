// What's chosen on a computer as it's saved (`box/settings.db`): what a scenario finds there, or
// puts there while Kuvo runs. (Kuvo reads it at each use, but hears of nothing changed from outside.)
import { existsSync } from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

function open(home, use) {
  const db = new DatabaseSync(path.join(home, "box/settings.db"), { timeout: 10000 });
  try { return use(db); } finally { db.close(); }
}

/** An area's settings by name; nothing chosen is an empty one. */
export const chosen = (home, area) => !existsSync(path.join(home, "box/settings.db")) ? {} : open(home, db =>
  Object.fromEntries(db.prepare("SELECT name, json FROM setting WHERE area = ?").all(area).map(row => [row.name, JSON.parse(row.json)])));

/** Changes an area's settings: those in `change`, each as it's to be. */
export const choose = (home, area, change) => open(home, db => {
  for (const [name, value] of Object.entries(change)) {
    db.prepare("INSERT OR REPLACE INTO setting (area, name, json) VALUES (?, ?, ?)").run(area, name, JSON.stringify(value));
  }
});
