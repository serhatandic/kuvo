// Kuvo sends and saves only what changed: what one change of each kind sends to the other computers
// and writes to the disks, in a setup with short lists and in one with long ones, side by side.
// Red when a file is written the same again, when a small change writes a large file whole, when
// longer lists make a change dearer, or when a kind of change costs more than its limit. What isn't
// right yet is in `known`: its fix takes its line out, and the line is red once it isn't true.
//   KUVO_CHANGE_COSTS=print shows every number instead, for setting a limit.
// Real: three computers, their link, and all they keep. Stand-ins: the relay and the scripted
// agent. A debug box says what it sends and saves (KUVO_TEST_RELAY_TRAFFIC, KUVO_TEST_DISK).
import assert from "node:assert/strict";
import fs from "node:fs";
import { DatabaseSync } from "node:sqlite";
import path from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { saveItems } from "./queue-store.mjs";
import { readSetup } from "./setup-store.mjs";

const app = { "x-kuvo-from": "app" }, names = ["Studio", "Lab", "Spare"], hour = 3_600_000;
const range = n => Array.from({ length: n }, (_, at) => at);
const print = process.env.KUVO_CHANGE_COSTS === "print";

const short = { items: 12, sessions: 14, archived: 6, bots: 2, wakes: 3, vault: 6 };
const long = { notes: 1_500, items: 300, receipts: 200, sessions: 100, archived: 150, bots: 4, wakes: 30, vault: 100 };

// What goes by the clock, whatever is done: `nothing` counts it, a change doesn't.
const clockKinds = /^(activity|still|other)$/;
const clockFiles = /^run\/(setup-relay-lease|activity\/\*)\.json$/;
/** More than this at once is a file written whole for a small change. */
const large = 16_000;
/** What isn't right yet, by the file or the kind of mail (`name`), and where it isn't in every change (`on`).
 *  `sometimes`: it isn't seen in every run. */
const known = [
  { why: "After a start the usage index may look through the conversations again", on: /starts again/, name: /^(agents\/usage\/insights-2\.sqlite-wal|seat\.insights)$/, sometimes: true },
];
/** The most a change of each kind may send and save, in bytes, and wait for the disks: all three computers
 *  together, without the files in `known`. About half more than measured, and room for what a minute's
 *  check adds when it falls in the same moment. A fix that makes a kind cheaper lowers its line. */
const limits = {
  "nothing": [6_000, 45_000, 70],
  "a queue item's status": [2_100, 90_000, 20],
  "a queue item's status, from another computer": [2_400, 170_000, 20],
  "a session renamed": [3_200, 55_000, 45],
  "a session renamed on another computer": [3_200, 55_000, 45],
  "a session archived": [4_900, 40_000, 45],
  "a session out of the archive": [4_500, 40_000, 45],
  "a turn starts": [3_200, 330_000, 130],
  "a turn ends": [6_300, 210_000, 130],
  "a bot renamed": [3_500, 60_000, 130],
  "a wake-up added": [1_000, 35_000, 90],
  "a Vault item added": [7_000, 300_000, 35],
  "a Vault item renamed": [7_000, 300_000, 30],
  // The old limits excluded the entire setup. Count its pages separately so
  // the allowance for the other files stays exactly as tight as before.
  "a label added": [3_400, 35_000, 45, 35_000],
  "a setting changed": [6_800, 60_000, 70, 70_000],
  "a computer starts again": [16_000, 70_000, 150],
};

const general = file => file.replace(/(ses|bot|wqi|gch|chat|msg|act|wak|usr)_[A-Za-z0-9_-]+/g, "$1_*").replace(/[A-Za-z0-9_-]{22,}/g, "*").replace(/\d{4,}/g, "*").replace(/\.kuvo-write-[^/]*$/, "");

/** The pages a database's log has now: how many since it began anew, and their size. */
function logged(file) {
  let bytes;
  try { bytes = fs.readFileSync(file); } catch { return; }
  if (bytes.length < 32) return { began: "", pages: 0, size: 0 };
  const size = bytes.readUInt32BE(8) + 24, began = bytes.toString("hex", 16, 24);
  let pages = 0;
  while (32 + (pages + 1) * size <= bytes.length && bytes.toString("hex", 32 + pages * size + 8, 32 + pages * size + 16) === began) pages++;
  return { began, pages, size };
}

function logs(home) {
  const found = new Map();
  for (const entry of fs.readdirSync(home, { recursive: true })) if (entry.endsWith("-wal")) { const log = logged(path.join(home, entry)); if (log) found.set(entry, log); }
  return found;
}

async function costs(t, many) {
  const { computer, relay } = await bench(t, { agents: true, presenceEvents: true });
  const boxes = {}, runs = {}, ask = {}, sent = [], saved = [], now = Date.now();
  let last = Date.now();
  for (const [index, name] of names.entries()) {
    const box = boxes[name] = await computer(name), directory = path.join(box.home, "../project"), chats = path.join(box.home, "chats");
    seedPeerSetup(box.home, relay.url, index + 1, names.length, undefined, {}, ({ boxes }) => boxes.forEach((row, n) => row.name = names[n]));
    if (many.receipts) {
      const file = path.join(box.home, "run/link.json");
      const setup = JSON.parse(fs.readFileSync(file));
      setup.sharedOutcomes = Object.fromEntries(range(many.receipts).map(i => [`op_${String(i).padStart(32, "0")}`, {
        kind: "queueLabels", epoch: 0, sequence: i + 1, baseRevision: i, status: "committed",
        proposal: String(i).padStart(43, "a"), mutationDigest: String(i).padStart(43, "b"),
      }]));
      write(file, JSON.stringify(setup));
    }
    write(path.join(box.home, "bin/bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
    fs.mkdirSync(directory, { recursive: true }); fs.mkdirSync(chats, { recursive: true });
    // Only the conversations we rename have a history. Their warm-up turn takes it into SQLite.
    const seed = (id, at, more) => box.agents.seed(id, { title: `Review the release changes for project ${at}`, directory, created: now - (at + 2) * hour, updated: now - (at + 1) * hour, ...more });
    for (const n of range(many.sessions)) {
      const history = n === 3 && name !== "Spare" ? range(many === long ? 40 : 2).map(at => ({
        type: "assistant", id: `msg_step${at}`, model: { providerID: "codex-cli", id: "gpt-5.4" },
        time: { created: now - 5 * hour + at * 1000, completed: now - 5 * hour + at * 1000 + 1 },
        tokens: { input: 100, output: 20 }, content: [],
      })) : undefined;
      seed(`ses_${name}${n}`, n, { messages: history });
    }
    // The conversation whose turn is counted has had that many before it, each with its note for Undo.
    if (many.notes && name === "Lab") write(path.join(box.home, "agents/sessions/ses_Lab5/agent.json"), JSON.stringify({
      threads: { "codex-cli": { state: {}, beforePrompts: Object.fromEntries(range(many.notes).map(at => [`msg_earlier${at}`, { seen: `msg_earlier${at - 1}`, seenSteers: [] }])) } },
      snapshots: Object.fromEntries(range(many.notes).map(at => [`msg_earlier${at}`, { before: "a".repeat(40), at: now - (many.notes - at) * 60_000, files: ["src/one.rs"], after: "b".repeat(40), until: now - (many.notes - at) * 60_000 + 1000 }])),
    }));
    for (const n of range(many.archived)) seed(`ses_${name}Old${n}`, n + 3000, { metadata: { "kuvo.archived": true } });
    for (const n of range(many.bots)) {
      const id = `bot_helper${name}${n}`, folder = path.join(box.home, "bots", id), at = new Date(now - n * hour).toISOString();
      write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name: `Helper ${name} ${n}`, job: "Reviews releases", look: { color: "mint", shape: "round", face: "calm" }, created: at, updated: at }));
      write(path.join(folder, "session"), `ses_helper${name}${n}`); write(path.join(folder, "MEMORY.md"), "# Memory\n");
      box.agents.seed(`ses_helper${name}${n}`, { title: `Helper ${n}`, directory: folder, metadata: { kuvo: { bot: id } } });
    }
  }
  const stamp = { at: now, by: { user: true } };
  saveItems(path.join(boxes.Studio.home, "run/work-queue"), "usr_you", range(many.items).map(n => ({ id: "wqi_" + String(n + 1).padStart(20, "0"), owner: "usr_you", title: `Check the release on computer ${n}`, number: n + 1, order: n,
    status: n % 6 ? "done" : "todo", body: "All conversations are there after the update. ".repeat(8), created: stamp, updated: stamp, sessions: [], notes: [], events: [] })));

  const start = async name => {
    const run = runs[name] = boxes[name].start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1", KUVO_TEST_DISK: "1" });
    const homes = [boxes[name].home, fs.realpathSync(boxes[name].home)];
    const within = file => { const home = homes.find(home => file.startsWith(home + "/")); return general(home ? file.slice(home.length + 1) : file); };
    createInterface({ input: run.child.stderr }).on("line", line => {
      const [, kind, bytes] = line.match(/^relay-frame (\S+) (\d+)$/) ?? [];
      if (kind) { sent.push({ from: name, kind, bytes: Number(bytes) }); if (!clockKinds.test(kind)) last = Date.now(); return; }
      if (line.startsWith("disk-insights ")) { saved.push({ how: "insights", file: line.slice("disk-insights ".length) }); return; }
      const [, how, rest] = line.match(/^disk-(file|added|wait) (.+)$/) ?? [];
      if (!how) return;
      const [, same, size, file] = how === "wait" ? [, , 0, rest] : rest.match(/^(?:(same|new) )?(\d+) (.+)$/);
      const row = { on: name, how, same: same === "same", bytes: Number(size), file: within(file) };
      if (how === "file" && row.file === "agents/sessions/ses_*/session.json") row.header = path.basename(path.dirname(file));
      saved.push(row); if (!clockFiles.test(row.file)) last = Date.now();
    });
    ask[name] = boxes[name].connect(await run.ready(60_000));
  };
  await Promise.all(names.map(start));
  const ok = async answer => { const said = await answer; assert.ok(said.status < 300, `${said.status} ${said.text?.slice(0, 250)}`); return said.json; };
  /** Nothing sent or saved for `still`, but for what goes by the clock. */
  const quiet = async (still, most = 60_000) => { last = Date.now(); for (const begun = Date.now(); Date.now() - last < still && Date.now() - begun < most;) await delay(100); };
  await until(async () => (await Promise.all(names.map(name => ask[name]("GET", "kuvo/computers")))).every(answer => answer.json?.computers?.filter(row => row.reach === "connected").length === names.length), "They never met.", 90_000, 200);
  const Studio = (...asked) => ask.Studio(...asked), Lab = (...asked) => ask.Lab(...asked);
  const rows = {};
  async function changeSetting() {
    const page = await ok(Studio("GET", "kuvo/settings/updates", undefined, app)), row = page.groups.flatMap(group => group.rows).find(row => row.choices?.length > 1);
    await ok(Studio("PATCH", "kuvo/settings/updates", { row: row.id, value: row.choices.find(choice => choice.id !== row.value).id, was: row.revision }, app));
  }
  if (many.toggles) {
    await quiet(3000);
    // Wait for the actual save on all three, including the member's signed
    // copy, before counting the pages and mail of the next change.
    const stores = names.map(name => new DatabaseSync(path.join(boxes[name].home, "run/setup.db"), { readOnly: true }));
    try {
      const read = stores.map(db => db.prepare("SELECT json_extract(json, '$.sequence') AS n FROM shared WHERE kind='setupChoices'"));
      for (let i = 1; i <= many.toggles; ++i) {
        const previous = read[0].get()?.n ?? 0;
        await measure(i, async () => {
          await changeSetting();
          await until(() => read.every(query => query.get()?.n > previous), "The setting never reached all three computers.");
        }, 100);
      }
    } finally { for (const db of stores) db.close(); }
    const [owner, ...members] = names.map(name => readSetup(path.join(boxes[name].home, "run/link.json")));
    const choices = owner.shared.setupChoices;
    assert.ok(choices.offlineEdits.versions.length > 1);
    for (const member of members) {
      const signed = JSON.parse(Buffer.from(member.setupReplica.d, "base64url"));
      assert.deepEqual(member.shared.setupChoices, choices);
      assert.deepEqual(signed.body.replica.setupChoices, choices);
    }
    return rows;
  }
  if (many.renames) {
    const edits = "kuvo/data/edits", kind = "queueLabels", ids = [];
    for (const n of range(60)) ids.push((await ok(Studio("POST", "kuvo/work-queue/labels", { add: `Release ${n}` }, app))).label.id);
    await quiet(3000);
    const stores = names.map(name => new DatabaseSync(path.join(boxes[name].home, "run/setup.db"), { readOnly: true }));
    try {
      const read = stores.map(db => db.prepare(`SELECT json_extract(json, '$.sequence') AS n FROM shared WHERE kind='${kind}'`));
      for (let i = 1; i <= many.renames; ++i) {
        const previous = read[0].get().n, { revision } = await ok(Studio("GET", `${edits}?kind=${kind}`, undefined, app));
        await measure(i, async () => {
          await ok(Studio("POST", edits, { ref: { kind }, operation: `rename-${i}`, baseRevision: revision, fields: { [`${ids[i % ids.length]}:name`]: `Renamed ${i}` } }, app));
          await until(() => read.every(query => query.get().n > previous), "The label never reached all three computers.");
        }, 100);
      }
    } finally { for (const db of stores) db.close(); }
    const [owner, ...members] = names.map(name => readSetup(path.join(boxes[name].home, "run/link.json")).shared[kind]);
    assert.equal(owner.offlineEdits.versions.length, 8);
    for (const member of members) assert.deepEqual(member, owner);
    return rows;
  }
  // (A Vault's first item waits for each computer to say whether it has a list.)
  await until(async () => (await Studio("POST", "kuvo/vault/items", { kind: "note", name: "First", values: { text: "Made up" }, who: [], inlineKey: true }, app, 60_000)).status < 300, "The Vault takes no first item.", 90_000, 500);
  const file = path.join(boxes.Studio.home, "../passwords.json");
  write(file, JSON.stringify({ encrypted: false, items: range(many.vault).map(at => ({ id: String(at), type: 1, name: `Login ${at}`, login: { uris: [{ uri: `https://site-${at}.example.test` }], username: "you", password: "made up " + at } })) }));
  const read = await ok(Studio("POST", "kuvo/vault/import/read", { path: file }, app, 60_000));
  await ok(Studio("POST", "kuvo/vault/import/add", { token: read.token, ids: read.items.map(item => item.id), who: [] }, app, 120_000));
  for (const at of range(many.wakes)) await ok(Studio("POST", `kuvo/wakes/ses_Studio${at % 10}`, { due: Math.floor(now / 1000) + 30 * 86400 + at, note: "Look at the release again." }, app));
  await quiet(6000, 120_000);
  // (The first change after all this was made up has the usage index look through it once more.)
  for (const name of ["Studio", "Lab"]) { await ok(ask[name]("POST", `kuvo/sessions/ses_${name}0/rename`, { title: "The first change" }, app)); await quiet(4000, 20_000); }
  // The first turn makes its database. Looking up the model's context window
  // must leave the header alone until the outcome, even on this first turn.
  let earlyHeaders = 0;
  for (const [name, id] of [["Studio", "ses_Studio3"], ["Studio", "ses_Studio4"], ["Lab", "ses_Lab3"], ["Lab", "ses_Lab5"]]) {
    const before = saved.length;
    await boxes[name].agents.holdTurn(id);
    earlyHeaders += saved.slice(before).filter(row => row.on === name && row.header === id).length;
    await boxes[name].agents.finishTurn(id);
  }
  // (What's searched is read in at first, a while after the start.)
  const pages = () => JSON.stringify(names.map(name => [...logs(boxes[name].home)]));
  await until(async () => { const before = pages(); await quiet(5000); return pages() === before; }, "It never came to rest.", 120_000);

  async function measure(what, act, still = 2500) {
    const [sentBefore, savedBefore, logsBefore] = [sent.length, saved.length, Object.fromEntries(names.map(name => [name, logs(boxes[name].home)]))];
    await act();
    await quiet(still, 15_000);
    const row = rows[what] = { kinds: {}, files: {}, same: {}, whole: {}, waited: {}, waits: 0, insights: [] };
    const count = (list, key, bytes) => list[key] = (list[key] ?? 0) + bytes;
    for (const { kind, bytes } of sent.slice(sentBefore)) if (what === "nothing" || !clockKinds.test(kind)) count(row.kinds, kind, bytes);
    for (const { how, same, bytes, file } of saved.slice(savedBefore)) {
      if (how === "insights") { row.insights.push(file); continue; }
      if (what !== "nothing" && clockFiles.test(file)) continue;
      if (how === "wait") { row.waits++; count(row.waited, file, 1); } else count(row.files, file, bytes);
      // (An empty file says something by its time.)
      if (same && bytes) count(row.same, file, bytes);
      if (how === "file" && bytes > large) row.whole[file] = Math.max(row.whole[file] ?? 0, bytes);
    }
    for (const name of names) for (const [file, { began, pages, size }] of logs(boxes[name].home)) {
      const before = logsBefore[name].get(file), more = before?.began === began ? pages - before.pages : pages;
      if (more > 0) count(row.files, general(file), more * size);
    }
  }
  /** The cheapest of three: a database now and then divides a full page, and writes those beside it too. */
  async function measureThree(what, act) {
    const total = row => Object.values(row.files).reduce((sum, bytes) => sum + bytes, 0), tries = [];
    for (const n of range(3)) { await measure(what, () => act(n)); tries.push(rows[what]); }
    rows[what] = tries.reduce((least, row) => total(row) < total(least) ? row : least);
  }
  const secret = (await ok(Studio("GET", "kuvo/vault", undefined, app))).items[0].id;
  await measure("a queue item's status", () => ok(Studio("PATCH", "kuvo/work-queue/items/7", { operation: "s1", status: "waiting" }, app)));
  await measure("a queue item's status, from another computer", () => ok(Lab("PATCH", "kuvo/work-queue/items/8", { operation: "s2", status: "waiting" }, app)));
  await measure("a session renamed", () => ok(Studio("POST", "kuvo/sessions/ses_Studio3/rename", { title: "Another name" }, app)));
  await measure("a session renamed on another computer", () => ok(Lab("POST", "kuvo/sessions/ses_Lab3/rename", { title: "Another name" }, app)));
  await measure("a session archived", () => ok(Studio("POST", "kuvo/sessions/ses_Studio4/archive", { archived: true }, app)));
  await measure("a session out of the archive", () => ok(Studio("POST", "kuvo/sessions/ses_Studio4/archive", { archived: false }, app)));
  // (Looked at all the while, or the last to close it folds its log away before its pages are counted.)
  const looking = new DatabaseSync(path.join(boxes.Lab.home, "agents/sessions/ses_Lab5/messages-v1.sqlite"), { readOnly: true });
  looking.prepare("SELECT count(*) FROM message").get();
  await measure("a turn starts", () => boxes.Lab.agents.holdTurn("ses_Lab5"));
  rows["a turn starts"].earlyHeaders = earlyHeaders;
  await measure("a turn ends", () => boxes.Lab.agents.finishTurn("ses_Lab5"));
  looking.close();
  await measure("a bot renamed", () => ok(Studio("PATCH", "kuvo/bots/bot_helperStudio0", { name: "Renamed" }, app)));
  await measure("a wake-up added", () => ok(Studio("POST", "kuvo/wakes/ses_Studio1", { due: Math.floor(now / 1000) + 86400, note: "One more." }, app)));
  await measureThree("a Vault item added", n => ok(Studio("POST", "kuvo/vault/items", { kind: "note", name: `One more, ${n}`, values: { text: "Made up" }, who: [], inlineKey: true }, app)));
  await measure("a Vault item renamed", () => ok(Studio("PATCH", `kuvo/vault/items/${secret}`, { name: "Renamed" }, app)));
  await measure("a label added", () => ok(Studio("POST", "kuvo/work-queue/labels", { add: "Later" }, app)));
  await measure("a setting changed", changeSetting);
  // (Long after the start, whose first minute has more to do.)
  await measure("nothing", () => delay(62_000), 0);
  await measure("a computer starts again", async () => {
    await runs.Lab.stop();
    await start("Lab");
    await until(async () => (await Lab("GET", "kuvo/computers")).json?.computers?.filter(row => row.reach === "connected").length === names.length, "It's not back.", 60_000, 200);
  }, 5000);
  return rows;
}

test("a change sends and saves what it changed, however long the lists are", { timeout: 480_000 }, async t => {
  const [few, lots] = await Promise.all([costs(t, short), costs(t, long)]);
  const total = list => Object.values(list).reduce((sum, bytes) => sum + bytes, 0);
  const wrong = [], used = new Set();
  const say = (on, name, words) => {
    const row = known.find(row => row.name.test(name) && (!row.on || row.on.test(on)));
    if (row) used.add(row); else wrong.push(`${on}: ${name} ${words}`);
  };
  for (const [on, row] of Object.entries(lots)) {
    const base = few[on];
    if (print) {
      console.log(`${on}: sent ${total(base.kinds)} / ${total(row.kinds)}, saved ${total(base.files)} / ${total(row.files)}, waits ${base.waits} / ${row.waits}`);
      for (const part of ["kinds", "files", "same", "whole", "waited"]) for (const name of new Set([...Object.keys(base[part]), ...Object.keys(row[part])])) console.log(`    ${part} ${name} ${base[part][name] ?? 0} / ${row[part][name] ?? 0}`);
      continue;
    }
    for (const side of [base, row]) {
      if (on.startsWith("a session renamed") && side.insights.some(id => /^ses_(Studio|Lab)3$/.test(id))) wrong.push(`${on}: Insights opened the transcript for a title`);
      if (on.includes("archive") && side.insights.includes("ses_Studio4")) wrong.push(`${on}: Insights opened the transcript for an archive change`);
      if (on === "a turn starts" && (side.earlyHeaders || side.files["agents/sessions/ses_*/session.json"])) wrong.push("A turn republished the conversation's facts before they changed");
      for (const [file, bytes] of Object.entries(side.same)) say(on, file, `is written the same again, ${bytes} bytes`);
      for (const [file, bytes] of Object.entries(side.whole)) say(on, file, `is written whole, ${bytes} bytes`);
    }
    for (const part of ["kinds", "files"]) for (const [name, bytes] of Object.entries(row[part])) {
      const before = base[part][name] ?? 0;
      // (A database's log has whole pages, more of them in a longer list, and is let go now and then. One
      // record of usage is in ten indexes, and comes from another computer when the two next talk of it.)
      const room = part === "kinds" ? 1_500 : name.endsWith("-wal") ? 6 * large : large;
      if (bytes > before * 1.5 + room) say(on, name, `takes ${bytes} bytes, and ${before} with short lists`);
    }
    const counted = Object.entries(row.files).filter(([file]) => !known.some(row => row.name.test(file) && (!row.on || row.on.test(on)))).reduce((sum, [, bytes]) => sum + bytes, 0);
    const [sent, saved, waits, setupLimit] = limits[on];
    const setup = setupLimit === undefined ? 0 : setupBytes(row);
    if (setupLimit !== undefined && (!setup || setup > setupLimit)) wrong.push(`${on}: setup saved ${setup}, expected 1 to ${setupLimit}`);
    const cost = [total(row.kinds), counted - setup, row.waits];
    [["sent", sent, row.kinds], ["saved", saved, row.files], ["waits", waits, row.waited]].forEach(([what, most, parts], at) => {
      if (cost[at] > most) wrong.push(`${on}: ${what} ${cost[at]}, more than ${most}: ${Object.entries(parts).sort((a, b) => b[1] - a[1]).slice(0, 8).map(([name, count]) => `${name} ${count}`).join(", ")}`);
    });
  }
  for (const row of known) if (!print && !row.sometimes && !used.has(row)) wrong.push(`"${row.why}" is right now: take its line out of \`known\``);
  assert.deepEqual(wrong, []);
});

const setupBytes = row => (row.files["run/setup.db-wal"] ?? 0) + (row.files["run/setup.head"] ?? 0);

test("a label renamed again and again doesn't write its earlier versions again", { timeout: 360000 }, async t => {
  const edits = await costs(t, { ...short, renames: 24 });
  for (const i of [1, 8, 24]) console.log("COST label", i, setupBytes(edits[i]), "setup bytes,", edits[i].kinds.docs, "signed mail bytes,", edits[i].waited["run/setup.db"], "commits");
  // The first rename of all gives every name and colour a row of its own.
  for (const [i, row] of Object.entries(edits).slice(1)) assert.ok(setupBytes(row) <= 90_000, `Rename ${i} saved ${setupBytes(row)} bytes of the setup`);
});

test("a repeated setting edit costs the same after a hundred changes with a long queue and 200 receipts", { timeout: 360000 }, async t => {
  const edits = await costs(t, { ...short, items: 2000, receipts: 200, toggles: 100 });
  for (const i of [1, 8, 100]) {
    const row = edits[i];
    console.log("COST", i, setupBytes(row), "setup bytes,", row.kinds.docs, "signed mail bytes,", row.waited["run/setup.db"], "commits");
  }
  // A single commit can split a page or reuse one, so eight of them say little. The first fifty or so
  // also fill the database's pages (some 7% more each), and it stays there: 500 edits cost no more.
  const median = values => values.sort((a, b) => a - b)[Math.floor(values.length / 2)];
  for (const cost of [setupBytes, row => row.kinds.docs]) {
    const values = Object.values(edits).map(cost);
    assert.ok(values.every(n => n > 0));
    const first = median(values.slice(0, 25)), last = median(values.slice(-25));
    assert.ok(last <= first * 1.25, `Repeated edits grew from ${first} to ${last} bytes`);
  }
});
