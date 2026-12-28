// What one computer used goes to another when somebody looks, and once a day for safekeeping.
// The screen distinguishes figures being updated from those of a computer that can't be reached.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import path from "node:path";
import { createInterface } from "node:readline";
import { DatabaseSync } from "node:sqlite";
import { mkdirSync } from "node:fs";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, until } from "./adapter.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { bench } from "./bench.mjs";

const isolated = folder => ({ CODEX_HOME: path.join(folder, "codex"), CLAUDE_CONFIG_DIR: path.join(folder, "claude"), KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1" });
const summary = "kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC";

/** A call of `tokens` in OpenCode on `box`. */
function used(box, tokens, calls = 1, sessions = 1) {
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

/** Two computers in one setup, each counting its own; `said` has what went about usage. */
async function pair(t, calls = 1) {
  const { computer, leases } = await bench(t);
  const boxes = { studio: await computer("Studio", undefined, isolated), lab: await computer("Lab", undefined, isolated) };
  const said = [], frames = [], runs = {}, ask = {};
  const start = async name => {
    const run = runs[name] = boxes[name].start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: run.child.stderr }).on("line", line => {
      const kind = line.match(/^relay-frame (seat(?:Part)?\.\S+)/)?.[1]?.replace("seatPart.", "seat.");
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
  // Let both screens pass the 45 s viewing period before measuring the full quiet interval.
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
    // Reading during the first 45 s would keep the screen open and Lab's last answer current.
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
  // The running writer can hold the database while committing a page.
  const live = name => new DatabaseSync(index(name), { readOnly: true, timeout: 10_000 });
  const calls = (name, tokens) => {
    const db = live(name);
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
    const db = live("studio");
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
    const db = live("lab");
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
  const { frames, ask } = await pair(t, calls);
  // The call list needs the records. The summary has its own smaller answer.
  const read = async () => (await ask.studio("GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC")).json.data;
  const count = () => {
    const sent = frames.splice(0);
    return ["studio", "lab"].map(name => {
      const own = sent.filter(frame => frame.name === name);
      return [own.length, own.reduce((sum, frame) => sum + frame.bytes, 0)];
    });
  };
  // Bill a whole minute without opening the screen, even if the first frame never comes.
  await delay(60_000);
  const idle = count();
  t.diagnostic(`closed, 60s, Studio and Lab [frames, bytes] ${JSON.stringify(idle)}`);
  assert.deepEqual(idle, [[0, 0], [0, 0]]);

  // Open on Studio, then close midway through catch-up. No timer or
  // incoming page should request the rest after the screen goes away.
  await read();
  await until(() => frames.some(frame => frame.name === "lab"), "no first page");
  await delay(4_000); // Two opportunities for the previous continuation timer.
  assert.deepEqual(frames.map(frame => frame.name).sort(), ["lab", "studio"]);

  // Reopen. Each full page advances the cursor. The last one needs
  // neither another pull nor an empty page.
  await until(async () => (await read()).totals.processed === 100 + calls * 40,
    "the record pages didn't finish", 120000, 2000);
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

test("the first Insights screen counts a year of 500,000 calls before the first copy", { timeout: 300000 }, async t => {
  const { runs, start, frames, boxes, ask } = await pair(t, 2);
  await runs.studio.stop();
  await runs.lab.stop();
  const index = name => path.join(boxes[name].home, "agents/usage/insights-2.sqlite");
  const db = new DatabaseSync(index("lab"));
  const { computer } = db.prepare("SELECT computer FROM event WHERE session='ses_used' LIMIT 1").get();
  const calls = 500000, day = 86400000, now = Date.now() - 1000;
  const insert = db.prepare(`INSERT INTO event
    (key,seq,received,at,session,computer,provider,account,model,agent,human,partial,tokens,input,cache_read,
     cache_write,output,processed,skills,body,supersedes,title)
    VALUES (?,?,?,?,?,?,'claude',?,'claude-fixture','build',0,0,?,?,?,0,?,?,'[]',?,?,?)`);
  const hash = value => createHash("sha256").update(JSON.stringify(value)).digest("hex");
  const daily = new Array(365).fill(0);
  daily[0] = 100 + 2 * 40; // Studio, plus the two calls already in Lab.
  db.exec("BEGIN");
  for (let i = 2; i < calls; i++) {
    const ago = Math.floor(i * 365 / calls), at = now - ago * day;
    const number = Math.floor(i / 200), session = "ses_fixture" + number;
    const call = "msg_" + hash(["call", i]).slice(0, 24), nativeSession = hash(["thread", number]).slice(0, 32);
    const key = hash(["claude", nativeSession, call]), supersedes = hash(["kuvo", session, "turn_" + Math.floor(i / 8)]);
    const account = computer + "/claude-code", title = "Fixture session " + number;
    const input = parseInt(key.slice(0, 4), 16), output = parseInt(key.slice(4, 8), 16), cacheRead = parseInt(key.slice(8, 12), 16);
    const body = JSON.stringify({ key, call, at, session, computer, provider: "claude", model: "claude-fixture",
      account, title, nativeSession, supersedes, agent: "build", tokens: { input, output, cacheRead, cacheWrite5m: 0, cacheWrite1h: 0 } });
    insert.run(key, i + 1, at, at, session, computer, account, input + output, input, cacheRead, output,
      input + output + cacheRead, body, supersedes, title);
    daily[ago] += input + output + cacheRead;
  }
  db.exec("UPDATE state SET body='500000' WHERE key='sequence'; COMMIT");
  assert.equal(db.prepare("SELECT count(*) AS n FROM event").get().n, calls);
  db.close();
  await start("lab");
  await start("studio");
  await until(async () => (await ask.studio("GET", "kuvo/computers", undefined, { "x-kuvo-from": "app" }))
    .json.computers.find(row => row.name === "Lab")?.reach === "connected", "Lab never came", 60000);

  const copied = () => {
    const db = new DatabaseSync(index("studio"), { readOnly: true });
    try { return db.prepare("SELECT count(*) AS n FROM event WHERE sender IS NOT NULL").get().n; }
    finally { db.close(); }
  };
  const sum = values => values.reduce((a, b) => a + b, 0);
  const read = async (period, filter = "", expected = sum(daily.slice(0, period))) => {
    frames.length = 0;
    const start = performance.now();
    let data;
    await until(async () => {
      const reply = await ask.studio("GET", summary.replace("period=7", "period=" + period) + filter);
      assert.equal(reply.status, 200);
      data = reply.json.data;
      if (data.totals.tokens !== expected && data.state !== "loading") {
        assert.ok(data.asOf || data.updatingComputers, "an incomplete count looked finished");
        assert.ok(data.computerNotes?.some(line => line.includes("partial")), "a partial figure needs words");
      }
      return data.totals.tokens === expected && !data.asOf && !data.updatingComputers;
    }, () => `${period} days: got ${data?.totals.tokens} of ${expected}, ${JSON.stringify(data?.computerNotes)}`, 12000, 2000);
    const bytes = sum(frames.map(frame => frame.bytes));
    t.diagnostic(`${period} days ${filter} in ${Math.round(performance.now() - start)} ms, ${bytes} B both ways`);
    assert.ok(bytes < 100000);
    assert.equal(sum(data.trend.map(d => d.tokens)), expected);
    for (const list of data.lists) assert.equal(sum(list.rows.map(r => r.tokens)), expected, list.key);
    return data;
  };
  assert.equal(copied(), 0);
  for (const period of [90, 30, 7, 1]) await read(period);
  assert.equal(copied(), 0);
  const claude = sum(daily.slice(0, 7)) - 180;
  const filtered = await read(7, "&provider=claude", claude);
  const id = key => encodeURIComponent(filtered.lists.find(l => l.key === key).rows[0].id);
  await read(7, "&model=" + id("models"), claude);
  await read(7, "&computer=" + id("computers"), claude + 80);
  await read(7, "&session=" + id("bots"), filtered.lists[0].rows[0].tokens);
  // Read the calls once. The first hundred are inside every period.
  await ask.studio("GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC");
  await until(() => copied() === 100, "no first page of calls", 20000);
  await read(90);
  await until(() => frames.some(frame => frame.name === "lab"), "no digest confirmation", 10000);
  t.diagnostic(`unchanged 90 days, ${sum(frames.map(frame => frame.bytes))} B both ways`);
  // Request and acknowledgement fit two envelopes with query key and digest.
  assert.ok(sum(frames.map(frame => frame.bytes)) <= 2 * 512, "sent unchanged groups");
  assert.equal(copied(), 100);
});

test("the last record page takes over without changing the screen", { timeout: 90000 }, async t => {
  const { ask, settled, frames } = await pair(t, 201);
  const screen = async () => {
    const { totals, trend, lists, change } = await settled("studio", 100 + 201 * 40);
    return { totals, trend, lists, change };
  };
  const before = await screen();
  frames.length = 0;
  const first = await ask.studio("GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC");
  assert.equal(first.json.data.totals.calls, 1);
  await until(async () => {
    const calls = await ask.studio("GET", "kuvo/agents/api/kuvo/insights?period=7&zone=UTC");
    return calls.json.data.totals.calls === 202;
  }, "the record copy did not complete", 30000, 2000);
  assert.equal(frames.filter(f => f.name === "lab").length, 3);
  assert.deepEqual(await screen(), before);
});

test("one new call updates an open Insights screen without sending every total again", { timeout: 120000 }, async t => {
  const { computer, relay } = await bench(t, { presenceEvents: true });
  const frames = [];
  const boxes = await Promise.all(["Studio", "Lab", "Spare"].map(async (name, i) => {
    const box = await computer(name, undefined, isolated);
    seedPeerSetup(box.home, relay.url, i + 1, 3);
    return box;
  }));
  const [studio, lab] = boxes;
  const calls = 12000;
  used(lab, 40, calls, 2000);
  const start = async box => {
    const run = box.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: run.child.stderr }).on("line", line => {
      const match = line.match(/^relay-frame seat(?:Part)?\.insights (\d+)/);
      if (match) frames.push({ from: boxes.indexOf(box), bytes: Number(match[1]) });
    });
    return box.connect(await run.ready());
  };
  await start(lab);
  const counted = n => {
    let db;
    try {
      db = new DatabaseSync(path.join(lab.home, "agents/usage/insights-2.sqlite"), { readOnly: true });
      return db.prepare("SELECT COUNT(*) AS n FROM event").get().n === n;
    } catch { return false; } finally { db?.close(); }
  };
  await until(() => counted(calls), "Lab didn't count its history", 45000, 250);
  const ask = await start(studio);
  await start(boxes[2]);
  await until(async () => (await ask("GET", "kuvo/computers")).json.computers
    .filter(row => row.reach === "connected").length === 3, "not all connected", 30000);
  const screen = async expected => {
    let data;
    await until(async () => {
      data = (await ask("GET", summary)).json.data;
      return data.totals.tokens === expected && !data.asOf && !data.updatingComputers;
    }, () => `got ${data?.totals.tokens} of ${expected}`, 40000, 1000);
    const sum = rows => rows.reduce((sum, row) => sum + row.tokens, 0);
    for (const list of data.lists) assert.equal(sum(list.rows), expected);
    assert.equal(sum(data.trend), expected);
    const sent = frames.splice(0);
    const bytes = sent.reduce((sum, frame) => sum + frame.bytes, 0);
    t.diagnostic(`${expected} tokens, ${sent.length} frames, ${bytes} bytes, Lab sent ${sent.filter(f => f.from === 1).reduce((sum, f) => sum + f.bytes, 0)}`);
    return { bytes, sent };
  };
  const first = await screen(40 * calls);
  assert.ok(first.bytes > 10000, "needs a large first answer");
  used(lab, 7);
  await until(() => counted(calls + 1), "new call not counted", 30000, 250);
  const change = await screen(40 * calls + 7);
  assert.ok(change.bytes < 4096, "sent the whole screen for one changed total");
  assert.equal(change.sent.length, 4, "one pull and answer per peer");
});

const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
test("a reader on either release still counts calls from the other", { timeout: 100000, skip: !previous }, async t => {
  const { computer, relay } = await bench(t);
  const readers = await Promise.all(["Studio", "Lab"].map(async (name, i) => {
    const box = await computer(name, i ? boxBinary(previous) : undefined, isolated);
    seedPeerSetup(box.home, relay.url, i + 1, 2);
    used(box, i ? 3 : 1, 101);
    const ask = box.connect(await box.start().ready());
    return async expected => until(async () => {
      const data = (await ask("GET", summary)).json.data;
      return data.totals.tokens === expected && !data.updatingComputers && !data.asOf;
    }, name + " never counted both histories", 40000, 1000);
  }));
  await Promise.all(readers.map(read => read(404)));
});
