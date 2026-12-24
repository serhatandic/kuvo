// Fails when a box with nothing to do keeps the computer busy: how much processor time it takes and
// how often it starts Git, in a minute each of rest, of an open app, and of sessions at work.
//
//   KUVO_BOX_BIN=<release kuvo-box> scripts/heavy.sh box node scripts/check-idle-box.mjs
//
// The box is real, in a home of its own as large as one used for months: 5,000 sessions, 1,200 of
// them in worktrees that are gone, and OpenCode's database, which nobody has open. The agent, the
// relay and `git` (which notes that it was started, then runs the real one) are stand-ins.
// A debug box takes several times the processor time: `--no-limits` only prints.
import { DatabaseSync } from "node:sqlite";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { openLine, write } from "../protocol/conformance/adapter.mjs";
import { scriptedCodex } from "../protocol/conformance/codex.mjs";

const SECONDS = Number(process.env.KUVO_IDLE_SAMPLE_SECONDS ?? 60);
const SETTLES = Number(process.env.KUVO_IDLE_SETTLE_SECONDS ?? 60);
// Of one processor core, and Gits in the minute.
// (Six folders, whose pull requests are looked for once a minute: six Gits each.)
const LIMITS = { "at rest": [3, 60], "app open": [5, 60], "sessions at work": [25, 150] };

const realGit = execFileSync("git", ["--exec-path"], { encoding: "utf8" }).trim() + "/git";
const codex = await scriptedCodex();
const { home } = codex;
const project = path.join(codex.root, "project");
const started = path.join(codex.root, "git-started");
const git = (...args) => execFileSync(realGit, ["-C", project, ...args], { env: codex.env, stdio: "ignore" });

const id = n => `ses_${String(n).padStart(26, "0")}`;
function seed() {
  const shim = path.join(codex.root, "shim");
  write(path.join(shim, "git"), `#!/bin/sh\necho "$*" >> '${started}'\nexec '${realGit}' "$@"\n`, { mode: 0o755 });
  write(started, "");
  codex.env.PATH = shim + ":" + codex.env.PATH;
  write(path.join(project, "code.txt"), "one\n");
  git("init", "-q", "-b", "main");
  git("add", ".");
  git("commit", "-qm", "first");
  const trees = Array.from({ length: 1200 }, (_, n) => path.join(home, "data/opencode/worktree/abc123", `tree-${n}`));
  const here = trees.slice(0, 5);
  here.forEach((root, n) => git("worktree", "add", "-q", "-b", `kuvo/tree-${n}`, root));
  write(path.join(home, "box/worktrees.json"), JSON.stringify({
    worktrees: trees.map((root, n) => ({ project, root, branch: `kuvo/tree-${n}`, base: "main", used: true })),
  }));
  for (let n = 0; n < 5000; n++) codex.seed(id(n), { directory: trees[n] ?? project, title: `Session ${n}`, activity: Date.now() - n * 60_000 });
  const database = path.join(home, "data/opencode/opencode.db");
  fs.mkdirSync(path.dirname(database), { recursive: true });
  const db = new DatabaseSync(database);
  db.exec(`PRAGMA journal_mode=wal;
    CREATE TABLE credential(id TEXT PRIMARY KEY, integration_id TEXT, label TEXT NOT NULL, value TEXT NOT NULL, connector_id TEXT, method_id TEXT, active INTEGER, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL);
    CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL);
    INSERT INTO credential VALUES('cred_1','openai','mine','{}',NULL,'key',1,1,1);`);
  db.close();
}

/** Processor seconds the box itself has taken. */
function taken(pid) {
  if (process.platform === "linux") {
    const [, after] = fs.readFileSync(`/proc/${pid}/stat`, "utf8").split(/\) (?=[A-Z] )/);
    const fields = after.split(" ");
    return (Number(fields[11]) + Number(fields[12])) / 100;
  }
  return execFileSync("ps", ["-o", "time=", "-p", String(pid)], { encoding: "utf8" })
    .trim().split(/[:-]/).reduce((sum, part) => sum * 60 + Number(part), 0);
}
const gits = () => fs.readFileSync(started, "utf8").split("\n").filter(Boolean);

let failed = false;
async function sample(label, during) {
  const { pid } = codex.listener;
  const [cpu, ran, began] = [taken(pid), gits().length, performance.now()];
  const stop = new AbortController();
  const busy = during?.(stop.signal);
  await delay(SECONDS * 1000);
  const seconds = (performance.now() - began) / 1000;
  const core = 100 * (taken(pid) - cpu) / seconds;
  const now = gits().slice(ran);
  stop.abort();
  await busy;
  const [most, times] = LIMITS[label];
  const over = core > most || now.length * 60 / seconds > times;
  failed ||= over;
  console.log(`${over ? "TOO MUCH" : "ok      "}  ${label}: ${core.toFixed(1)}% of a core (at most ${most}), Git started ${now.length} times (at most ${times} a minute)`);
  const kinds = Map.groupBy(now, args => args.replace(/-c \S+ ?/g, "").slice(0, 90));
  for (const [args, each] of [...kinds].sort((a, b) => b[1].length - a[1].length).slice(0, 5)) console.log(`          ${each.length}× git ${args}`);
}

/** Ten sessions, half of them in worktrees, each saved anew every five seconds, as agents at work do. */
async function atWork(signal) {
  for (let n = 0; !signal.aborted; n++) {
    const file = path.join(home, "agents/sessions", id(n % 10 < 5 ? n % 10 : 2000 + n % 10), "session.json");
    const row = JSON.parse(fs.readFileSync(file, "utf8"));
    row.time.updated = row.time.activity = Date.now();
    fs.writeFileSync(file + ".new", JSON.stringify(row));
    fs.renameSync(file + ".new", file);
    await delay(500, undefined, { signal }).catch(() => {});
  }
}

let line;
try {
  seed();
  await codex.start();
  await delay(SETTLES * 1000);
  await sample("at rest");
  const topics = { sessions: "kuvo/sessions/list/events", bots: "kuvo/bots/events", work: "kuvo/work/events", queue: "kuvo/work-queue/events?owner=all&glance=1" };
  line = await openLine(codex.listener, "?watch=" + Buffer.from(JSON.stringify(topics)).toString("base64url"), "kuvo/line", { "x-kuvo-from": "app" }, (3 * SECONDS + 60) * 1000);
  await delay(5000);
  await sample("app open");
  await sample("sessions at work", atWork);
} finally {
  line?.close();
  await codex.close();
}
if (failed && !process.argv.includes("--no-limits")) process.exitCode = 1;
