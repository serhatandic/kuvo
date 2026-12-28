import path from 'node:path';
import { createHash } from 'node:crypto';
import { DatabaseSync } from 'node:sqlite';
import { mkdirSync } from 'node:fs';

export const route = 'kuvo/agents/api/kuvo/usage/settings';
/** Cards without what goes by the clock (a piece's finished `words`, `wordsChangeAt`): each piece as an older client reads it. */
export const unsaid = value => Array.isArray(value) ? value.map(unsaid) : value && typeof value === 'object'
  ? Object.fromEntries(Object.entries(value).filter(([key, each]) => key !== 'wordsChangeAt' && !(key === 'words' && typeof each === 'string')).map(([key, each]) => [key, unsaid(each)])) : value;
export const isolated = folder => ({ CODEX_HOME: path.join(folder, 'codex'), CLAUDE_CONFIG_DIR: path.join(folder, 'claude'), KUVO_TEST_PRICE_FEEDS: 'off', KUVO_TEST_PATH_ONLY: '1' });
// Antigravity's plan limits are off in Kuvo (Google's terms); these cases turn the switch on to keep its reader proven.
export const antigravityOn = folder => ({ ...isolated(folder), KUVO_TEST_ANTIGRAVITY_LIMITS: '1' });

/** A call of `tokens` in OpenCode on `box`. */
export function used(box, tokens, calls = 1, sessions = 1) {
  const folder = path.join(box.home, "data", "opencode"), now = Date.now() - 1000;
  mkdirSync(folder, { recursive: true });
  const db = new DatabaseSync(path.join(folder, "opencode.db"));
  try {
    db.exec("CREATE TABLE IF NOT EXISTS session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE IF NOT EXISTS session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT)");
    db.prepare("INSERT OR IGNORE INTO session_v2 VALUES (?,?,?,?)").run("ses_used", "Work", null, "{}");
    const put = db.prepare("INSERT INTO session_message VALUES (?,?,?,?,?,?)");
    db.exec("BEGIN");
    const session = n => n ? "ses_" + createHash("sha256").update(String(n)).digest("hex").slice(0, 24) : "ses_used";
    const title = db.prepare("INSERT OR IGNORE INTO session_v2 VALUES (?,?,?,?)");
    for (let n = 1; n < sessions; n++) title.run(session(n), "Work " + n, null, "{}");
    for (let n = 0; n < calls; n++) {
      const at = now - n;
      put.run(`call-${at}-${tokens}`, session(n % sessions), "assistant", at, at,
        JSON.stringify({ time: { completed: at }, model: { providerID: "opencode-go", id: "claude-opus-4-6" }, tokens: { input: tokens, output: 0, cache: { read: 0, write: 0 } }, cost: 0.01 }));
    }
    db.exec("COMMIT");
  } finally { db.close(); }
}
