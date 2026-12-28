// What a box with nothing to do still does with its files, and what one short turn costs: files
// opened, looked at and settled on the disk, conversation databases opened, and who asks for each.
//
//   KUVO_BOX_BIN=<debug kuvo-box> scripts/heavy.sh observe node scripts/measure-idle-files.mjs
//
// The box is real (a debug one, which names its calls), in a home of its own with 1,000 finished
// conversations; the agent and the relay are stand-ins. Only on a Mac. `--who 12` names more
// callers.
import { DatabaseSync } from "node:sqlite";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { openLine, write } from "../protocol/conformance/adapter.mjs";
import { scriptedCodex } from "../protocol/conformance/codex.mjs";

if (process.platform !== "darwin") throw new Error("This measurement needs a Mac.");
const SECONDS = Number(process.env.KUVO_IDLE_SAMPLE_SECONDS ?? 35);
const SESSIONS = Number(process.env.KUVO_IDLE_SESSIONS ?? 1000);
const SHOWN = process.argv.includes("--who") ? Number(process.argv[process.argv.indexOf("--who") + 1]) : 5;
const STEPS = 10;

const codex = await scriptedCodex();
const home = codex.home;
const notes = path.join(codex.root, "counted");
fs.mkdirSync(notes, { recursive: true });
const counter = path.join(codex.root, "count.dylib");
execFileSync("/usr/bin/cc", ["-O1", "-dynamiclib", "-o", counter, new URL("idle-files/count.c", import.meta.url).pathname]);
Object.assign(codex.env, { DYLD_INSERT_LIBRARIES: counter, KUVO_COUNT_FILES: notes });

const id = n => `ses_${String(n).padStart(26, "0")}`;
function seed() {
  const made = path.join(codex.root, "messages.sqlite");
  const db = new DatabaseSync(made);
  db.exec(`CREATE TABLE message(position INTEGER PRIMARY KEY, id TEXT, body TEXT NOT NULL, insight TEXT, artifacts TEXT);
    CREATE INDEX message_id ON message(id); PRAGMA user_version=1;`);
  const add = db.prepare("INSERT INTO message(position, id, body) VALUES (?, ?, ?)");
  const now = Date.now() - 3600_000;
  [{ id: "msg_a", type: "user", text: "Hello", time: { created: now } },
    { id: "msg_b", type: "assistant", agent: "build", content: [{ type: "text", text: "Hello." }], time: { created: now + 1, completed: now + 2 } },
    { id: "msg_c", type: "idle", outcome: "succeeded", time: { created: now + 3 } }].forEach((row, n) => add.run(n, row.id, JSON.stringify(row)));
  db.exec("PRAGMA journal_mode=WAL");
  db.close();
  for (let n = 0; n < SESSIONS; n++) {
    codex.seed(id(n), { title: `Session ${n}`, activity: Date.now() - (n + 1) * 60_000 });
    fs.copyFileSync(made, path.join(home, "agents/sessions", id(n), "messages-v1.sqlite"));
  }
}

/** What was noted of process `pid` from byte `from` on. (All of it can be more than a string holds.) */
function noted(pid, from, to = fs.statSync(path.join(notes, String(pid))).size) {
  const file = fs.openSync(path.join(notes, String(pid))), bytes = Buffer.alloc(to - from);
  fs.readSync(file, bytes, 0, bytes.length, from);
  fs.closeSync(file);
  return bytes.toString().split("\n");
}
const names = new Map();
function name(base, addresses) {
  const fresh = [...new Set(addresses)].filter(each => !names.has(each));
  for (let at = 0; at < fresh.length; at += 2000) {
    const some = fresh.slice(at, at + 2000);
    const lines = execFileSync("/usr/bin/atos", ["-o", codex.binary.file, "-l", base, ...some], { encoding: "utf8", maxBuffer: 1 << 28 }).trim().split("\n");
    some.forEach((each, n) => names.set(each, lines[n] ?? "?"));
  }
}
/** The path a symbol of Rust's begins with: its crate, modules and function. */
function spoken(line) {
  const symbol = line.split(" ")[0], parts = [];
  if (!symbol.startsWith("_R")) return "";
  for (const found = /(Cs[0-9A-Za-z]*_)?(\d+)_?/g; ;) {
    const match = found.exec(symbol);
    if (!match || (match[1] && parts.length)) break;
    const from = match.index + match[0].length, word = symbol.slice(from, from + Number(match[2]));
    if (!match[1] && !parts.length) continue;
    parts.push(word);
    found.lastIndex = from + word.length;
  }
  return parts.join("::");
}
const PLUMBING = /^(kuvo_os|kuvo_store)(::|$)/;
/** The first of our own functions in a call's trail, below the ones every file goes through. */
function who(trail) {
  const ours = trail.map(each => spoken(names.get(each) ?? "")).filter(each => each.startsWith("kuvo_"));
  return ours.find(each => !PLUMBING.test(each)) ?? ours.at(-1)
    ?? trail.map(each => (names.get(each) ?? "").split(" ")[0]).filter(each => each.startsWith("_R")).slice(0, 3).join(" < ");
}
const isFolder = file => { try { return fs.statSync(file).isDirectory(); } catch { return false; } };
function report(label, rows, base, minutes) {
  const own = fs.realpathSync(home), parsed = rows.map(row => {
    const [what, file, trail = ""] = row.split("\t");
    return { what, file: file ?? "", trail: trail.trim().split(" ").filter(Boolean) };
  });
  const kinds = {
    "settled on the disk": each => each.what === "settle",
    "of these, folders": each => each.what === "settle" && isFolder(each.file),
    "of these, once for each save's folders": each => each.what === "settle" && each.file === "/",
    "of these, folders above Kuvo's own": each => each.what === "settle" && !path.resolve(each.file).startsWith(own),
    "conversation databases opened": each => each.what === "open" && each.file.endsWith("/messages-v1.sqlite"),
    "conversation files looked at": each => each.what === "look" && each.file.includes("/agents/sessions/"),
    "other files looked at": each => each.what === "look" && !each.file.includes("/agents/sessions/"),
    "files opened": each => each.what === "open" && !each.file.endsWith("/messages-v1.sqlite"),
    "folders listed": each => each.what === "list",
  };
  console.log(`\n${label}${minutes === 1 ? "" : ", a minute"}`);
  for (const [kind, takes] of Object.entries(kinds)) {
    const some = parsed.filter(takes);
    console.log(`  ${String(Math.round(some.length / minutes)).padStart(7)}  ${kind}`);
    if (!some.length || kind.startsWith("of these")) continue;
    name(base, some.flatMap(each => each.trail));
    const groups = Map.groupBy(some, each => who(each.trail));
    for (const [from, each] of [...groups].sort((a, b) => b[1].length - a[1].length).slice(0, SHOWN)) {
      console.log(`           ${String(Math.round(each.length / minutes)).padStart(6)}× ${from}  ${path.relative(own, each[0].file.replace(/^\/tmp/, '/private/tmp')).slice(0, 70)}`);
    }
  }
}
async function sample(label, pid, during) {
  const from = fs.statSync(path.join(notes, String(pid))).size, began = performance.now();
  await during();
  const base = noted(pid, 0, 100)[0].split("\t")[1];
  report(label, noted(pid, from).slice(0, -1), base, during === rest ? (performance.now() - began) / 60000 : 1);
}
const rest = () => delay(SECONDS * 1000);

let line;
try {
  seed();
  await codex.start();
  const topics = { sessions: "kuvo/sessions/list/events", bots: "kuvo/bots/events", work: "kuvo/work/events", queue: "kuvo/work-queue/events?owner=all&glance=1" };
  line = await openLine(codex.listener, "?watch=" + Buffer.from(JSON.stringify(topics)).toString("base64url"), "kuvo/line", { "x-kuvo-from": "app" }, 600_000);
  const { pid } = codex.listener;
  // Its first looks through every conversation come first, some only after a first turn: it rests
  // once ten seconds bring little.
  const size = () => fs.statSync(path.join(notes, String(pid))).size;
  const rested = async () => {
    for (let quiet = 0, waited = 0; quiet < 2; waited += 5) {
      if (waited > 300) throw new Error("The box never came to rest.");
      const before = size();
      await delay(5000);
      quiet = size() - before > 200_000 ? 0 : quiet + 1;
    }
  };
  codex.script("work", Array.from({ length: STEPS }, (_, n) => [
    ["item/started", { item: { type: "commandExecution", id: `c${n}`, command: `echo ${n}`, cwd: home, status: "inProgress" } }],
    ["item/completed", { item: { type: "commandExecution", id: `c${n}`, command: `echo ${n}`, cwd: home, status: "completed", aggregatedOutput: `${n}\n`, exitCode: 0 } }],
    ["item/completed", { item: { type: "agentMessage", id: `a${n}`, text: `Step ${n}.` } }],
  ]).flat());
  const turn = async count => {
    await codex.prompt(id(3), "work");
    await codex.idles(id(3), count);
    await delay(3000);
  };
  await rested();
  await turn(1);
  await rested();
  await sample("The box at rest, the app open", pid, rest);
  await sample(`One turn of ${STEPS} commands`, pid, () => turn(2));
} finally {
  line?.close();
  await codex.close();
}
