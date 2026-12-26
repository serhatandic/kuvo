// What's chosen on a computer as it's saved (`box/settings.db`): what a scenario finds there, or
// puts there. (A running Kuvo hears of what's changed from outside.)
import { existsSync, mkdirSync } from "node:fs";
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

/** The computer's own settings, or null while it has none. */
export function settingsOf(home) {
  const { "kuvo:own": own, ...settings } = chosen(home, "settings");
  return own ? settings : null;
}

/** Keeps `settings` as the computer's own, before Kuvo first starts there or later. */
export const saveSettings = (home, settings) => save(home, "settings", { ...settings, "kuvo:own": true });

/** Keeps `values` as all there is in an area, before Kuvo first starts there or later. */
export function save(home, area, values) {
  mkdirSync(path.join(home, "box"), { recursive: true });
  open(home, db => {
    db.exec(`BEGIN IMMEDIATE;
      CREATE TABLE IF NOT EXISTS setting (area TEXT NOT NULL, name TEXT NOT NULL, json TEXT NOT NULL, PRIMARY KEY (area, name)) WITHOUT ROWID;
      PRAGMA user_version = 1;`);
    db.prepare("DELETE FROM setting WHERE area = ?").run(area);
    db.prepare("INSERT OR REPLACE INTO setting VALUES ('brought', ?, 'null')").run(area);
    const put = db.prepare("INSERT INTO setting VALUES (?, ?, ?)");
    for (const [name, value] of Object.entries(values)) if (value !== undefined) put.run(area, name, JSON.stringify(value));
    db.exec("COMMIT");
  });
}
