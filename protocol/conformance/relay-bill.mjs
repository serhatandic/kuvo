// What the relay is used for in one situation after another: real computers, the relay's own code
// (`real-relay.mjs`), and everything said counted. docs/architecture/relay-traffic.md says how it's read.
//   KUVO_BOX_BIN=… node protocol/conformance/relay-bill.mjs <plan> [--size small|real] [--minutes 10] [--out file]
// Plans: `alone`, `pair`, `three`, `five`, `lost`, `work`, `big`. `real` is about what a busy setup has: 2,000
// sessions and 270 worktrees on the main, 400 and 100 sessions on the others, 1,500 Work Queue items.
// Needs a debug box for what the mail is about. Runs for a while: in the background, never in CI.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { parseArgs } from "node:util";
import { openLine, readJSON, relayAddress, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { realRelay } from "./real-relay.mjs";

const { values, positionals: [plan] } = parseArgs({ allowPositionals: true, options: {
  size: { type: "string", default: "small" }, minutes: { type: "string", default: "10" }, settle: { type: "string", default: "4" }, out: { type: "string" }, quick: { type: "boolean", default: false }, only: { type: "string" } } });
// (--quick only tries the plan out: its numbers say nothing.)
const minute = values.quick ? 6_000 : 60_000, long = Number(values.minutes) * minute, settling = Number(values.settle) * minute;
const app = { "x-kuvo-from": "app" };
const real = values.size === "real";
const counts = { Studio: real ? 2000 : 20, Lab: real ? 400 : 20, Spare: real ? 100 : 20, Attic: 20, Cabin: 20 };
const cleanups = [];
const measured = [];
const boxes = {};

const { computer, relay } = await bench({ after: fn => cleanups.push(fn) }, { agents: true, relay: data => realRelay({ data }) });

function seed(name, box) {
  const directory = path.join(box.home, "..", "project");
  const folders = [directory];
  fs.mkdirSync(directory, { recursive: true });
  if (real && name === "Studio") {
    const git = (...args) => execFileSync("git", ["-c", "user.name=T", "-c", "user.email=t@example.test", ...args], { cwd: directory, stdio: "ignore", env: { ...box.env } });
    git("init", "-q"); write(path.join(directory, "README.md"), "# Project\n"); git("add", "."); git("commit", "-qm", "Start");
    for (let n = 0; n < 270; n++) { const tree = path.join(box.home, "..", "trees", `work-${n}`); git("worktree", "add", "-q", "-b", `work-${n}`, tree); folders.push(tree); }
  }
  const now = Date.now();
  for (let n = 0; n < counts[name]; n++) box.agents.seed(`ses_${name}${n}`, { title: `Review the release changes for project ${n}`, directory: folders[n % folders.length],
    created: now - (n + 2) * 3_600_000, updated: now - (n + 1) * 3_600_000,
    messages: [{ type: "user", text: `Look at change ${n}.` }, { type: "assistant", content: [{ type: "text", text: "It's right. ".repeat(20) }] }, { type: "idle", outcome: "succeeded" }] });
  const bot = `bot_helper${name}`, folder = path.join(box.home, "bots", bot), at = new Date(now).toISOString();
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: `Helper ${name}`, job: "Reviews releases", look: { color: "mint", shape: "round", face: "calm" }, created: at, updated: at }));
  write(path.join(folder, "session"), `ses_helper${name}`); write(path.join(folder, "via"), "bridge"); write(path.join(folder, "directory"), folder); write(path.join(folder, "MEMORY.md"), "# Memory\n");
  box.agents.seed(`ses_helper${name}`, { title: "Helper", directory: folder, metadata: { kuvo: { bot } } });
  if (name === "Studio") {
    const stamp = { at: now, by: { user: true } };
    write(path.join(box.home, "run/work-queue/queues/usr_you.json"), JSON.stringify({ formatVersion: 1, owner: "usr_you", items: Array.from({ length: real ? 1500 : 30 }, (_, i) => ({
      id: "wqi_" + createHash("sha256").update(String(i)).digest("hex").slice(0, 20), number: i + 1, title: `Check the release on computer ${i}`, owner: "usr_you",
      body: "All conversations and projects are there after the update. ".repeat(10), status: i % 6 ? "done" : "todo", priority: "normal", order: i, created: stamp, updated: stamp })) }));
  }
  if (name === "Studio" && plan === "big") {
    // Two chats to move: a small one, and one with 20 MB of pictures, which don't shrink.
    for (const [id, bytes] of [["ses_moveSmall", 0], ["ses_moveBig", 20_000_000]]) {
      const directory = path.join(box.home, "chats");
      fs.mkdirSync(directory, { recursive: true });
      const files = [];
      for (let n = 0; n * 2_000_000 < bytes; n++) { const file = path.join(box.home, "attachments", id, `picture-${n}.png`); write(file, randomBytes(2_000_000)); files.push(file); }
      box.agents.seed(id, { title: id, directory, metadata: { kuvo: { chat: directory } }, created: 10, updated: 10, messages: [
        { type: "user", text: "Keep these.", files: files.map(file => ({ name: path.basename(file), mime: "image/png", source: { type: "uri", uri: "file://" + file } })) },
        { type: "assistant", content: [{ type: "text", text: "Kept." }] }, { type: "idle", outcome: "succeeded" }] });
    }
  }
}

async function starts(name) {
  const one = boxes[name];
  one.run = one.box.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
  createInterface({ input: one.run.child.stderr }).on("line", line => {
    const said = line.match(/^relay-frame (\S+) (\d+)/);
    if (said) one.mail.push({ at: Date.now(), kind: said[1], bytes: Number(said[2]) });
  });
  one.record = await one.run.ready(120_000);
  one.ask = one.box.connect(one.record);
}

async function setUp(names) {
  for (const name of names) {
    const box = await computer(name);
    seed(name, box);
    boxes[name] = { box, mail: [] };
    if (name !== names[0]) {
      const invite = await boxes[names[0]].ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" }, 60_000);
      assert.equal(invite.status, 201, invite.text);
      await until(() => relay.lease(boxes[names[0]].setup), "The main never claimed its lease.", 30_000);
      const joined = await box.join(invite.json.code);
      assert.equal(joined.code, 0, joined.log);
    }
    await starts(name);
    const setup = (await boxes[name].ask("GET", "kuvo/setup", undefined, {}, 60_000)).json;
    Object.assign(boxes[name], { setup: setup.setup, key: setup.you.key });
  }
  await together(names);
  for (const name of names) boxes[name].address = relayAddress(Buffer.from(readJSON(path.join(boxes[name].box.home, "run/link.json")).secret, "base64url"));
}
const together = (names, within = 120_000) => Promise.all(names.map(name => until(async () =>
  (await boxes[name].ask("GET", "kuvo/computers", undefined, {}, 30_000)).json?.computers?.filter(row => names.includes(row.name) && row.reach === "connected").length === names.length || names.length === 1,
  `${name} doesn't see the others.`, within, 500)));

const add = (into, key, bytes) => { const row = into[key] ??= [0, 0]; row[0] += 1; row[1] += bytes; };
/** Counts what's said from `action` until `ms` after it. */
async function measure(situation, ms, action = () => {}) {
  if (values.only && !values.only.split(";").some(part => situation.includes(part))) return;
  const from = Date.now(), before = relay.used();
  const note = await action();
  await delay(Math.max(0, from + ms - Date.now()));
  const to = Date.now(), after = relay.used();
  const names = Object.fromEntries(Object.entries(boxes).flatMap(([name, { key, address }]) => [[key, name], ...address ? [[address.toString("base64url"), name]] : []]));
  const conns = new Map(relay.heard.filter(row => row.who).map(row => [row.conn, names[row.who] ?? "?"]));
  const by = {};
  for (const row of relay.heard) {
    if (row.at < from || row.at >= to) continue;
    const one = by[conns.get(row.conn) ?? "?"] ??= { up: {}, down: {}, mail: {} };
    add(row.up ? one.up : one.down, row.what, row.bytes);
  }
  for (const [name, { mail }] of Object.entries(boxes)) for (const row of mail) if (row.at >= from && row.at < to) add((by[name] ??= { up: {}, down: {}, mail: {} }).mail, row.kind, row.bytes);
  const result = { situation, seconds: (to - from) / 1000, ...(note ? { note } : {}), by,
    relay: { cpu: after.cpu - before.cpu, disk: after.disk - before.disk, writes: after.writes - before.writes, memory: after.memory } };
  measured.push(result);
  const sum = (dir) => Object.values(by).flatMap(one => Object.values(one[dir])).reduce(([n, b], row) => [n + row[0], b + row[1]], [0, 0]);
  console.log(`${situation}: ${result.seconds.toFixed(0)} s, to the relay ${sum("up").join(" / ")}, from it ${sum("down").join(" / ")}, relay ${result.relay.cpu.toFixed(0)} ms`);
  if (values.out) fs.writeFileSync(values.out, JSON.stringify({ plan, size: values.size, counts, measured }));
}

/** The app open on `name`: the window's own line, with nothing in it but the lists. */
async function opensApp(name, also = {}) {
  const topics = { sessions: "kuvo/setup/sessions/list/events?started=under&changes=rows", runsOn: "kuvo/setup/runs-on/events",
    waiting: "kuvo/setup/waiting/counts/events", computers: "kuvo/computers/events", bots: "kuvo/bots/events", notices: "kuvo/setup/notices/events",
    chats: "kuvo/group_chats/stream", groups: "kuvo/groups/events", moves: "kuvo/moves/events", here: "kuvo/at-computer/app/events?app=bill",
    settings: "kuvo/app-settings/events?app=bill", queue: "kuvo/work-queue/events?owner=all&counts=1&rows=20", work: "kuvo/work/events",
    usage: "kuvo/agents/api/kuvo/limits/events", ...also };
  const line = await openLine(boxes[name].record, "?watch=" + Buffer.from(JSON.stringify(topics)).toString("base64url"), "kuvo/line", app, 6 * 3_600_000);
  assert.equal(line.status, 200);
  const heard = {};
  let id;
  (async () => { try { for await (const said of line.frames()) { id ??= said.hello?.line ?? said.line; if (said.t) heard[said.t] = (heard[said.t] ?? 0) + 1; } } catch { /* closed */ } })();
  await boxes[name].ask("POST", "kuvo/at-computer/app", { app: "bill", offset: 0, state: "here" }, app);
  await until(() => id, "The line said no ID.");
  return { close: line.close, heard, watch: async more => {
    const changed = await boxes[name].ask("POST", "kuvo/line/watch", { line: id, watch: { ...topics, ...more } }, app);
    assert.ok(changed.status < 300, changed.text);
  } };
}
const conversation = (on, session) => Object.fromEntries(["events", "asks/events", "queue/events", "suggestion/events"].map(what => [what, `kuvo/peer-session/${boxes[on].key}/${session}/${what}`]));
async function reads(from, on, session) {
  for (const what of ["location", "session", "messages?limit=100&order=desc"]) {
    const answer = await boxes[from].ask("GET", `kuvo/peer-session/${boxes[on].key}/${session}/${what}`, undefined, app, 60_000);
    assert.equal(answer.status, 200, answer.text);
  }
}

/** An agent's turn of about `seconds`: words as they come, and every ten seconds a command with 4 KB of output. */
function working(seconds) {
  const steps = [];
  for (let second = 0; second < seconds; second++) {
    for (let part = 0; part < 5; part++) steps.push({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: `Reading part ${second}.${part} of the change, which looks right. ` } } }, { wait: 200 });
    if (second % 10 === 9) steps.push({ update: { sessionUpdate: "tool_call", toolCallId: `call${second}`, kind: "execute", title: "Run the tests", status: "in_progress", rawInput: { command: "npm test" } } },
      { wait: 50 }, { update: { sessionUpdate: "tool_call_update", toolCallId: `call${second}`, status: "completed", rawOutput: `ok ${second}\n`.repeat(500) } });
  }
  return steps;
}
let turns = 0;
async function prompts(name, session, steps) {
  const text = `Do turn ${++turns} of the bill`;
  boxes[name].box.agents.script(text, steps);
  const sent = await boxes[name].ask("POST", `kuvo/sessions/${session}/send`, { id: `msg_bill${turns}`, words: text, delivery: "steer" }, app, 60_000);
  assert.equal(sent.status, 200, sent.text);
  await until(() => boxes[name].box.agents.prompts().some(prompt => prompt.includes(text)), "The agent never heard it.", 60_000);
}

const plans = {
  async alone() {
    await setUp(["Studio"]);
    await delay(settling);
    await measure("one computer, idle", long);
    const line = await opensApp("Studio");
    await delay(minute);
    await measure("one computer, app open", long);
    line.close();
  },
  async pair() {
    await setUp(["Studio", "Lab"]);
    await delay(settling);
    await measure("two computers, idle", long);
    let line = await opensApp("Studio");
    await delay(minute);
    await measure("two computers, app open on the main", long);
    line.close();
    await delay(3 * minute);
    line = await opensApp("Lab");
    await delay(minute);
    await measure("two computers, app open on the other", long);
    const { ask } = boxes.Studio;
    await measure("nothing done, a minute", minute);
    await measure("one Work Queue item added", minute, async () => {
      const made = await ask("POST", "kuvo/work-queue/items", { title: "Something new", body: "What to do. ".repeat(20), operation: "bill-one" }, app, 60_000);
      assert.equal(made.status, 200, made.text);
    });
    await measure("one Work Queue item changed on the other computer", minute, async () => {
      const changed = await boxes.Lab.ask("PATCH", "kuvo/work-queue/items/7", { status: "in-progress", operation: "bill-two" }, app, 60_000);
      return changed.status === 200 ? undefined : changed.text.slice(0, 200);
    });
    await measure("one setting changed", minute, async () => {
      const page = (await ask("GET", "kuvo/settings/updates", undefined, app, 60_000)).json;
      const rows = page.groups.flatMap(group => group.rows), row = rows.find(row => row.choices?.length > 1);
      assert.ok(row, `Nothing to choose on the page: ${JSON.stringify(rows).slice(0, 1500)}`);
      const value = row.choices.find(choice => choice.id !== row.value).id;
      const changed = await ask("PATCH", "kuvo/settings/updates", { row: row.id, value, was: row.revision }, app, 60_000);
      assert.equal(changed.status, 200, changed.text);
      return `${row.id}: ${value}`;
    });
    await measure("one computer renamed", minute, async () => {
      const changed = await ask("PATCH", `kuvo/computers/${boxes.Lab.key}`, { name: "Lab" + " 2" }, { "x-kuvo-from": "mac" }, 60_000);
      assert.equal(changed.status, 200, changed.text);
    });
    await measure("one message to a bot on the other computer", minute, async () => {
      boxes.Lab.box.agents.script("How is the release", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "All good." } } }]);
      // As send_message leaves it for Kuvo to bring over.
      write(path.join(boxes.Studio.box.home, "run/outbox/sending/ltr_billHello.json"), JSON.stringify({ from: "ses_helperStudio", to: "ses_helperLab", text: "How is the release?", peer: boxes.Lab.key, at: Date.now(), wait: false }));
      await until(() => boxes.Lab.box.agents.prompts().some(prompt => prompt.includes("How is the release?")), "The bot never heard it.", 50_000);
    });
    line.close();
  },
  async three() {
    const all = ["Studio", "Lab", "Spare"];
    await setUp(all);
    await delay(settling);
    await measure("three computers, idle", long);
    // As a lid closing: everything of its Kuvo stops where it is, and the relay isn't told.
    const asleep = boxes.Spare.run.child.pid;
    process.kill(asleep, "SIGSTOP");
    try {
      await measure("three computers, one just gone to sleep", 5 * minute);
      await measure("three computers, one asleep", Math.max(long, 20 * minute));
    } finally { process.kill(asleep, "SIGCONT"); }
    await measure("three computers, one woken", 2 * minute);
    await together(all);
  },
  async five() {
    await setUp(["Studio", "Lab", "Spare", "Attic", "Cabin"]);
    await delay(settling);
    await measure("five computers, idle", long);
  },
  async lost() {
    const all = ["Studio", "Lab"];
    await setUp(all);
    await delay(settling);
    await measure("nothing done, two minutes", 2 * minute);
    const without = async ms => { const back = relay.disconnect(boxes.Lab.address); await delay(ms); back(); };
    await measure("connection lost for 5 seconds", 2 * minute, () => without(5000));
    await measure("connection lost for half an hour: while it's away", 30 * minute, async () => { boxes.Lab.back = relay.disconnect(boxes.Lab.address); });
    await measure("connection lost for half an hour: as it's back", 3 * minute, () => boxes.Lab.back());
    await together(all, 300_000);
    await measure("one computer's Kuvo restarted", 3 * minute, async () => { await boxes.Lab.run.stop(); await starts("Lab"); });
    await together(all, 300_000);
    await measure("the main's Kuvo restarted", 3 * minute, async () => { await boxes.Studio.run.stop(); await starts("Studio"); });
    await together(all, 300_000);
    await relay.restart();
    await measure("the relay restarted", 3 * minute);
    await together(all, 300_000);
  },
  async work() {
    await setUp(["Studio", "Lab"]);
    await delay(settling);
    const span = Math.min(long, 5 * minute), seconds = Math.ceil((span + 1.5 * minute) / 1000);
    await measure("nobody at work", span);
    await prompts("Lab", "ses_Lab0", working(seconds));
    await delay(minute / 3);
    await measure("an agent at work on the other computer, no app open", span);
    await delay(1.7 * minute);
    const line = await opensApp("Studio");
    await delay(minute / 2);
    await prompts("Lab", "ses_Lab1", working(seconds));
    await delay(minute / 3);
    await measure("an agent at work there, app open on the main, its session not in view", span);
    await delay(1.7 * minute);
    await prompts("Lab", "ses_Lab2", working(seconds));
    await delay(minute / 3);
    await measure("an agent at work there, its session in view", span, async () => { await reads("Studio", "Lab", "ses_Lab2"); await line.watch(conversation("Lab", "ses_Lab2")); });
    await delay(1.7 * minute);
    await measure("a quiet session there, in view", span, async () => { await line.watch(conversation("Lab", "ses_Lab3")); await reads("Studio", "Lab", "ses_Lab3"); });
    await line.watch({});
    line.close();
  },
  async big() {
    await setUp(["Studio", "Lab"]);
    const { box } = boxes.Studio;
    await delay(settling);
    await measure("nothing done, two minutes", 2 * minute);
    for (const id of ["ses_moveSmall", "ses_moveBig"]) await measure(`moving a chat: ${id}`, 3 * minute, async () => {
      let last;
      await until(async () => (last = await boxes.Studio.ask("GET", `kuvo/moves/places?kind=chat&id=${id}`, undefined, app, 30_000)).json?.places?.some(place => place.key === boxes.Lab.key && place.ok), () => `It can't move: ${last?.text}`, 60_000, 500);
      const begun = await boxes.Studio.ask("POST", "kuvo/moves", { kind: "chat", id, to: boxes.Lab.key, receipt: true }, app, 60_000);
      assert.equal(begun.status, 202, begun.text);
      const started = Date.now();
      await until(() => fs.existsSync(path.join(boxes.Lab.box.home, "agents/sessions", id, "session.json")) && !fs.existsSync(path.join(box.home, "agents/sessions", id, "session.json")), "It never moved.", 160_000, 100);
      return `took ${Date.now() - started} ms`;
    });
  },
};

let failed;
try {
  assert.ok(plans[plan], `Plans: ${Object.keys(plans).join(", ")}`);
  await plans[plan]();
} catch (error) { failed = error; console.error(error, relay.log().slice(-2000)); for (const [name, one] of Object.entries(boxes)) console.error(name, one.run?.log().slice(-3000)); }
for (const cleanup of cleanups.reverse()) await cleanup();
process.exit(failed ? 1 : 0);
