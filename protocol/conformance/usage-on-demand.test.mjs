// What one computer used goes to another when somebody looks, and once a day for safekeeping.
// The screen distinguishes figures being updated from those of a computer that can't be reached.
import assert from "node:assert/strict";
import path from "node:path";
import { createInterface } from "node:readline";
import { DatabaseSync } from "node:sqlite";
import { mkdirSync } from "node:fs";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { until } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const isolated = folder => ({ CODEX_HOME: path.join(folder, "codex"), CLAUDE_CONFIG_DIR: path.join(folder, "claude"), KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1" });
const summary = "kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC";

/** A call of `tokens` in OpenCode on `box`. */
function used(box, tokens, calls = 1) {
  const folder = path.join(box.home, "data", "opencode"), now = Date.now() - 1000;
  mkdirSync(folder, { recursive: true });
  const db = new DatabaseSync(path.join(folder, "opencode.db"));
  try {
    db.exec("CREATE TABLE IF NOT EXISTS session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE IF NOT EXISTS session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT)");
    db.prepare("INSERT OR IGNORE INTO session_v2 VALUES (?,?,?,?)").run("ses_used", "Work", null, "{}");
    const put = db.prepare("INSERT INTO session_message VALUES (?,?,?,?,?,?)");
    db.exec("BEGIN");
    for (let n = 0; n < calls; n++) {
      const at = now - n;
      put.run(`call-${at}-${tokens}`, "ses_used", "assistant", at, at,
        JSON.stringify({ time: { completed: at }, model: { providerID: "opencode-go", id: "claude-opus-4-6" }, tokens: { input: tokens, output: 0, cache: { read: 0, write: 0 } }, cost: 0.01 }));
    }
    db.exec("COMMIT");
  } finally { db.close(); }
}

/** Two computers in one setup, each counting its own; `said` has what went about usage. */
async function pair(t, calls = 1) {
  const { computer, leases } = await bench(t);
  const boxes = { studio: await computer("Studio", undefined, isolated), lab: await computer("Lab", undefined, isolated) };
  const said = [], frames = [], runs = {}, ask = {};
  const start = async name => {
    const run = runs[name] = boxes[name].start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: run.child.stderr }).on("line", line => {
      const kind = line.match(/^relay-frame (seat\.\S+)/)?.[1];
      if (kind === "seat.insights") frames.push({ name, bytes: Number(line.split(" ").at(-1)), at: performance.now() });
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
  used(boxes.lab, 40, calls);
  // Bring the reader online only once the whole backlog is available.
  if (calls > 1) await runs.studio.stop();
  await start("lab");
  if (calls > 1) {
    await until(() => {
      let db;
      try {
        db = new DatabaseSync(path.join(boxes.lab.home, "agents/usage/insights-2.sqlite"), { readOnly: true });
        return db.prepare("SELECT COUNT(*) AS n FROM event WHERE session='ses_used'").get().n === calls;
      } catch { return false; } finally { db?.close(); }
    }, "Lab didn't count its calls", 30000, 250);
    frames.length = 0;
    await start("studio");
  }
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
  return { boxes, runs, ask, start, said, frames, look, settled };
}

test("usage goes to another computer when it's looked at there, and says so until it's all there", { timeout: 320000 }, async t => {
  const { boxes, runs, start, said, look, settled } = await pair(t);
  // Read both ways, then leave both screens.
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

test("a day without looking saves just the new calls at the committed cursor", { timeout: 410000 }, async t => {
  const { boxes, runs, start, frames } = await pair(t, 101);
  const index = name => path.join(boxes[name].home, "agents/usage/insights-2.sqlite");
  const calls = (name, tokens) => {
    const db = new DatabaseSync(index(name), { readOnly: true });
    try { return db.prepare("SELECT COUNT(*) AS n FROM event WHERE tokens=?").get(tokens).n; }
    finally { db.close(); }
  };
  // Advance just the daily clock in the stopped reader's home. Nobody opens
  // Insights, even for the first copy. Never change the committed cursor.
  const tomorrow = async () => {
    await runs.studio.stop();
    const db = new DatabaseSync(index("studio"));
    let after;
    try {
      after = db.prepare("SELECT CAST(body AS INTEGER) AS n FROM state WHERE key LIKE 'cursor/%'").get()?.n;
      const aged = db.prepare("UPDATE state SET body=CAST(body-? AS INTEGER) WHERE key LIKE 'peer-whole/%' OR key LIKE 'peer-copy/%' RETURNING json_type(body) AS type")
        .all(24 * 60 * 60_000);
      assert.deepEqual(aged.map(row => row.type), ["integer"]);
    } finally { db.close(); }
    frames.length = 0;
    await start("studio");
    return after;
  };
  await until(() => {
    const db = new DatabaseSync(index("studio"), { readOnly: true });
    try { return db.prepare("SELECT 1 FROM state WHERE key LIKE 'peer-copy/%'").get(); }
    finally { db.close(); }
  }, "no first daily deadline", 80000, 250);
  assert.deepEqual(frames, []);
  await tomorrow();
  // A restarted reader can wait for the next minute's announcement to
  // confirm that the other computer is present and supports the daily pull.
  await until(() => calls("studio", 40) === 100, "missing first page", 80000, 250);
  await until(() => calls("studio", 40) === 101, "missing continuation", 80000, 250);
  const pulls = frames.filter(frame => frame.name === "studio");
  const pages = frames.filter(frame => frame.name === "lab");
  assert.deepEqual([pulls.length, pages.length], [2, 2]);
  assert.ok(pulls[1].at - pulls[0].at >= 59_000, "background pages came less than a minute apart");
  assert.ok(pulls.every(frame => frame.bytes <= 256));
  assert.ok(pages[0].bytes <= 512 + 100 * 16 && pages[1].bytes <= 512 + 512);

  await runs.lab.stop();
  used(boxes.lab, 7);
  await start("lab");
  await until(() => calls("lab", 7) === 1, "Lab didn't count the new call", 30000);

  for (const changed of [true, false]) {
    const after = await tomorrow();
    await until(() => frames.some(frame => frame.name === "lab") && calls("studio", 7) === 1,
      "the daily copy never came", 80000, 250);
    await delay(4500); // Two chances to fall back into the two-second catch-up.
    assert.deepEqual(frames.map(frame => frame.name).sort(), ["lab", "studio"]);
    const db = new DatabaseSync(index("lab"), { readOnly: true });
    try {
      const requested = db.prepare("SELECT json_extract(body, '$.after') AS n FROM state WHERE key LIKE 'served/%'").get();
      assert.equal(requested.n, after, "the copy must start at the reader's committed cursor");
    } finally { db.close(); }
    const sent = ["studio", "lab"].map(name => frames.find(frame => frame.name === name).bytes);
    t.diagnostic(`daily, ${changed ? "one new call" : "unchanged"}, cursor and answer ${JSON.stringify(sent)} bytes`);
    assert.ok(sent[0] <= 256); // One cursor and epoch, including the encrypted envelope.
    // No change fits the uncompressed empty page (250 ASCII bytes with a
    // 64-digit epoch and three-digit offsets), its seal, frame and address.
    assert.ok(sent[1] <= (changed ? 512 + 512 : 250 + 48 + 5 + 17));
  }
});

test("an idle minute with thirty pages of Insights waiting costs nothing", { timeout: 220000 }, async t => {
  // At 100 records a page, 3,001 records would keep a reader pulling
  // every two seconds for the whole minute, ending with one partial page.
  const calls = 3001;
  const { frames, look, settled } = await pair(t, calls);
  const count = () => {
    const sent = frames.splice(0);
    return ["studio", "lab"].map(name => {
      const own = sent.filter(frame => frame.name === name);
      return [own.length, own.reduce((sum, frame) => sum + frame.bytes, 0)];
    });
  };
  await delay(60_000);
  const idle = count();
  t.diagnostic(`closed, 60s, Studio and Lab [frames, bytes] ${JSON.stringify(idle)}`);
  assert.deepEqual(idle, [[0, 0], [0, 0]]);

  // Open on Studio, then close midway through catch-up. No timer or
  // incoming page should request the rest after the screen goes away.
  await look("studio");
  await until(() => frames.some(frame => frame.name === "lab"), "no first page");
  await delay(4_000); // Two opportunities for the previous continuation timer.
  assert.deepEqual(frames.map(frame => frame.name).sort(), ["lab", "studio"]);

  // Reopen. Each full page advances the cursor. The last one needs
  // neither another pull nor an empty page.
  await settled("studio", 100 + calls * 40, 120000);
  const open = count();
  t.diagnostic(`open, Studio and Lab [frames, bytes] ${JSON.stringify(open)}`);
  const pages = Math.ceil(calls / 100);
  assert.deepEqual(open.map(([n]) => n), [pages, pages]);
  assert.ok(open[0][1] <= pages * 256); // One cursor, its epoch and the encrypted envelope.
  // The calls share the same session, title and counts. Allow a 512-byte
  // packed page header and 16 bytes per changing call id and timestamp.
  assert.ok(open[1][1] <= pages * 512 + calls * 16);
  // Wait through the former 15-second refresh. No fresh screen request.
  await delay(16_000);
  assert.deepEqual(count(), [[0, 0], [0, 0]]);
});
