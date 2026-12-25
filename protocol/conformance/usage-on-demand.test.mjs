// What one computer used goes to another when somebody looks at it there, and not before. The figures
// kept until then say they're being updated, and those of a computer that can't be asked how old they are.
// KUVO_LEAD_BIN, where given, is an earlier release, which sends and is sent usage as it always was.
import assert from "node:assert/strict";
import path from "node:path";
import { createInterface } from "node:readline";
import { DatabaseSync } from "node:sqlite";
import { mkdirSync } from "node:fs";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const isolated = folder => ({ CODEX_HOME: path.join(folder, "codex"), CLAUDE_CONFIG_DIR: path.join(folder, "claude"), KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1" });
const earlier = process.env.KUVO_LEAD_BIN && boxBinary(process.env.KUVO_LEAD_BIN);
const summary = "kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC";

/** A call of `tokens` in OpenCode on `box`. */
function used(box, tokens) {
  const folder = path.join(box.home, "data", "opencode"), now = Date.now() - 1000;
  mkdirSync(folder, { recursive: true });
  const db = new DatabaseSync(path.join(folder, "opencode.db"));
  try {
    db.exec("CREATE TABLE IF NOT EXISTS session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE IF NOT EXISTS session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT)");
    db.prepare("INSERT OR IGNORE INTO session_v2 VALUES (?,?,?,?)").run("ses_used", "Work", null, "{}");
    db.prepare("INSERT INTO session_message VALUES (?,?,?,?,?,?)").run(`call-${now}-${tokens}`, "ses_used", "assistant", now, now,
      JSON.stringify({ time: { completed: now }, model: { providerID: "opencode-go", id: "claude-opus-4-6" }, tokens: { input: tokens, output: 0, cache: { read: 0, write: 0 } }, cost: 0.01 }));
  } finally { db.close(); }
}

/** Two computers in one setup, each counting its own; `said` has what went about usage. */
async function pair(t, { studio: onStudio, lab: onLab } = {}) {
  const { computer, leases } = await bench(t);
  const boxes = { studio: await computer("Studio", onStudio, isolated), lab: await computer("Lab", onLab, isolated) };
  const said = [], runs = {}, ask = {};
  const start = async name => {
    const run = runs[name] = boxes[name].start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: run.child.stderr }).on("line", line => {
      const kind = line.match(/^relay-frame (seat\.\S+)/)?.[1];
      if (kind === "seat.insights" || kind === "seat.usage") said.push(`${name} ${kind}`);
    });
    ask[name] = boxes[name].connect(await run.ready());
  };
  used(boxes.studio, 100);
  await start("studio");
  const setup = (await ask.studio("GET", "kuvo/setup")).json;
  const code = await ask.studio("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(code.status, 201, code.text);
  await until(() => leases.leaseFor(setup.setup), "the main never claimed its lease");
  const joined = await boxes.lab.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  used(boxes.lab, 40);
  await start("lab");
  await until(async () => (await ask.studio("GET", "kuvo/computers", undefined, { "x-kuvo-from": "app" })).json.computers.find(row => row.name === "Lab")?.reach === "connected", "Lab never came", 30000);
  const look = async name => {
    const answer = await ask[name]("GET", summary);
    assert.equal(answer.status, 200, answer.text);
    return answer.json.data;
  };
  const settled = (name, tokens, within = 30000) => {
    let last;
    return until(async () => { last = await look(name); return last.totals.tokens === tokens && !last.asOf && !last.updatingComputers && last; },
      () => `${name} has ${JSON.stringify([last.totals.tokens, last.updatingComputers, last.behindComputers])}, not ${tokens}\n${runs[name].log().slice(-1500)}`, within, 250);
  };
  return { boxes, runs, ask, start, said, look, settled };
}

test("usage goes to another computer when it's looked at there, and says so until it's all there", { timeout: 320000 }, async t => {
  const { boxes, runs, start, said, look, settled } = await pair(t);
  // (Each has the other's once, whoever looks: a computer that's lost takes at most a day with it.)
  await settled("studio", 140);
  await settled("lab", 140);

  // Nobody looks: nothing is said, whatever is used.
  await delay(50_000);
  said.length = 0;
  used(boxes.lab, 7);
  used(boxes.studio, 3);
  await delay(75_000);
  assert.deepEqual(said, [], "usage went to a computer where nobody looks");

  // Somebody looks: what's kept at once, said to be updating, and Lab's latest within seconds.
  const first = await look("studio");
  assert.deepEqual(first.updatingComputers.map(row => row.name), ["Lab"]);
  assert.ok(first.updatingComputers[0].at > 0 && first.totals.tokens >= 140 && first.totals.tokens < 150 && !first.computerNotes, JSON.stringify(first.totals));
  const now = await settled("studio", 150, 15000);
  assert.equal(now.behindComputers, undefined);
  assert.ok(said.length <= 6, JSON.stringify(said));

  // Still in reach for the relay, but it says nothing: awaited for a while, then how old its figures are.
  process.kill(runs.lab.child.pid, "SIGSTOP");
  try {
    await delay(46_000);
    let last;
    await until(async () => { last = await look("studio"); return last.computerNotes && !last.updatingComputers; }, () => `never said Lab is silent: ${JSON.stringify(last.updatingComputers)}`, 150_000, 1000);
    assert.match(last.computerNotes[0], /^Lab (isn’t answering|is offline) · its usage is from \d\d:\d\d, updated once it’s back$/);
    assert.equal(last.totals.tokens, 150, "its last figures stay");
  } finally { process.kill(runs.lab.child.pid, "SIGCONT"); }
  await settled("studio", 150, 60000);

  // Off, and this computer started again: how old Lab's figures are is still known.
  await runs.lab.stop();
  await runs.studio.stop();
  await start("studio");
  const early = await look("studio");
  assert.ok(!early.computerNotes && early.updatingComputers?.length === 1, `said before anything was checked: ${JSON.stringify(early.computerNotes)}`);
  let off;
  await until(async () => { off = await look("studio"); return off.computerNotes; }, "never said Lab is off", 60_000, 1000);
  assert.ok(off.behindComputers[0].at > 0 && off.behindComputers[0].away, JSON.stringify(off.behindComputers));
  assert.equal(off.totals.tokens, 150);
});

for (const older of ["studio", "lab"]) test(`the ${older === "lab" ? "other computer" : "main"} is on an earlier release and has all usage as before`,
  { timeout: 240000, skip: !earlier && "no earlier box (KUVO_LEAD_BIN)" }, async t => {
    const { boxes, ask, look, settled } = await pair(t, { [older]: earlier });
    for (const name of ["studio", "lab"]) await ask[name]("GET", summary + "&refresh=1");
    await settled("studio", 140, 60000);
    await settled("lab", 140, 60000);
    used(boxes.lab, 7);
    used(boxes.studio, 3);
    await settled("studio", 150, 90000);
    await settled("lab", 150, 90000);
    const newer = await look(older === "lab" ? "studio" : "lab");
    assert.ok(!newer.updatingComputers && !newer.computerNotes, JSON.stringify([newer.updatingComputers, newer.computerNotes]));
  });
