// A made-up conversation as long as one gets: `rows` messages (93,000, about 213 MB, unless said), a
// plain one's or a bot's own chat (`bot`), put in a home before its box starts. The same each time.
//   first       "Zanzibar lighthouse" is only in the very first message.
//   some        "Activity Monitor" is in `SOME` messages, evenly apart, in each kind of place words show.
//   hidden      "quiet pelican" is only in what a bot did without its person, so a bot's chat never shows it.
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { seedAcpSession, providers } from "./acp.mjs";
import { write } from "./adapter.mjs";

export const SOME = 21;
const WORDS = ("the build log says that each file was read and written again before it was sent to another computer while nobody waited for it "
  + "release window panel button answer message project folder branch commit test error result number seconds memory network relay update "
  + "conversation agent queue item review change line page scroll picture colour theme shadow border margin index table column value").split(" ");

/** A small, seeded source of the same words each time. */
function source(seed) {
  let state = seed >>> 0;
  const next = () => (state = (Math.imul(state, 1664525) + 1013904223) >>> 0) / 2 ** 32;
  const words = count => { let text = ""; for (let n = 0; n < count; n++) text += (n ? " " : "") + WORDS[Math.floor(next() * WORDS.length)]; return text; };
  return { next, words };
}

export function seedLongConversation(home, id, { rows = 93_000, bytes = 213e6, bot, title = "A long conversation" } = {}) {
  const folder = path.join(home, "agents/sessions", id);
  seedAcpSession(home, id, providers.agy, { title, ...(bot && { directory: path.join(home, "bots", bot), metadata: { kuvo: { bot } } }) });
  if (bot) {
    const at = new Date(1e12).toISOString(), own = path.join(home, "bots", bot);
    write(path.join(own, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Archivist", job: "Keeps long notes", look: { color: "mint", shape: "round", face: "calm" }, created: at, updated: at }));
    write(path.join(own, "session"), id); write(path.join(own, "via"), "bridge"); write(path.join(own, "directory"), own); write(path.join(own, "MEMORY.md"), "# Memory\n");
  }
  fs.mkdirSync(folder, { recursive: true });
  const db = new DatabaseSync(path.join(folder, "messages-v1.sqlite"));
  db.exec(`PRAGMA journal_mode=WAL; PRAGMA synchronous=OFF; CREATE TABLE message(position INTEGER PRIMARY KEY, id TEXT, body TEXT NOT NULL, insight TEXT, artifacts TEXT); CREATE INDEX message_id ON message(id);`);
  const put = db.prepare("INSERT INTO message(position, id, body) VALUES (?, ?, ?)");
  const { next, words } = source(7);
  const TURN = 15, each = Math.floor(rows / SOME);
  let wrote = 0;
  const messageId = n => `msg_long${String(n).padStart(7, "0")}`;
  db.exec("BEGIN");
  for (let n = 0; n < rows; n++) {
    const at = n % TURN, turn = Math.floor(n / TURN), theirs = !bot || turn % 3 === 0;
    const base = { id: messageId(n), time: { created: 1e12 + n * 1000, completed: 1e12 + n * 1000 + 500 } };
    // (As long as brings the whole to `bytes`.)
    const left = Math.max(200, (bytes - wrote) / (rows - n));
    let row;
    if (at === 0) {
      const text = `${n === 0 ? "Zanzibar lighthouse: where this began. " : ""}${words(12)}?`;
      row = theirs
        ? { ...base, type: "user", text, metadata: { kuvo: { person: true, parts: { words: text } } } }
        : { ...base, type: "user", text: `[Wake-up] ${words(6)} quiet pelican`, metadata: { kuvo: { note: { line: "Woke up" }, person: false, wake: { summary: "Check", for: "bot" } } } };
    } else if (at === TURN - 1 || n === rows - 1) {
      row = { ...base, type: "idle", outcome: "succeeded" };
    } else if (at === TURN - 2) {
      // (The last words of a turn: what a bot's person is sure to be shown.)
      row = { ...base, type: "assistant", finish: "stop", content: [{ type: "text", text: `## ${words(4)}\n\n${words(60)}.\n\n- ${words(8)}\n- \`${words(2)}\`\n\n| ${words(1)} | ${words(1)} |\n|---|---|\n| ${words(3)} | ${words(2)} |\n\n${words(30)}.` }] };
    } else if (at % 4 === 1) {
      row = { ...base, type: "assistant", finish: "tool-calls", content: [{ type: "reasoning", text: words(40), time: { created: 1, completed: 2 } }, { type: "text", text: `${words(14)}.` }] };
    } else {
      const lines = [];
      for (let size = 0; size < left * 1.55; size += lines.at(-1).length + 2) lines.push(`${String(lines.length).padStart(4)}  ${words(5 + Math.floor(next() * 12))}`);
      row = { ...base, type: "assistant", finish: "tool-calls", content: [{ type: "tool", id: `call_${n}`, name: "shell", state: { status: "completed", input: { command: `rg ${words(2)}` }, content: [{ type: "text", text: lines.join("\n") }] } }] };
    }
    const body = JSON.stringify(row);
    wrote += body.length;
    put.run(n + 1, row.id, body);
  }
  // The words found in some, each time in the last words of a turn of the person's.
  const change = db.prepare("UPDATE message SET body = ? WHERE position = ?"), read = db.prepare("SELECT body FROM message WHERE position = ?");
  const written = ["Open **Activity** Monitor for it", "# ACTIVITY MONITOR", "| Activity Monitor | here |\n|---|---|\n| a | b |", "```\nActivity Monitor\n```", "Áctivity Monitor", "See [Activity](https://example.test/a) Monitor"];
  for (let n = 0; n < SOME; n++) {
    const turns = Math.floor((n * each + each / 2) / TURN), turn = turns - turns % 3, position = turn * TURN + TURN - 1;
    const row = JSON.parse(read.get(position).body);
    row.content[0].text += `\n\n${written[n % written.length]}`;
    change.run(JSON.stringify(row), position);
  }
  db.exec("COMMIT; PRAGMA wal_checkpoint(TRUNCATE)");
  db.close();
  return { bytes: wrote, messageId };
}
