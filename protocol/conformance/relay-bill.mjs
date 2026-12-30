// What the relay is used for in one situation after another: real computers, the relay's own code
// (`real-relay.mjs`), and everything said counted. docs/architecture/relay-traffic.md says how it's read.
//   KUVO_BOX_BIN=… node protocol/conformance/relay-bill.mjs <plan> [--size small|real] [--minutes 10] [--out file]
// Plans: `alone`, `pair`, `three`, `five`, `lost`, `work`, `big`, `night`. `real` is about what a busy setup has: 2,000
// sessions and 270 worktrees on the main, 400 and 100 sessions on the others, 1,500 Work Queue items.
// The night plan uses 5,000 sessions, 3,000 items and 3,000 turns in one history at real size.
// --busy runs five sessions, two sub-sessions and two bots and tries leaving a conversation followed while away.
// --extra adds three awake, unattended members to measure the cost of more recipients.
// --background gives the receiving test process macOS background priority after setup.
// On macOS set KUVO_TEST_PROFILE to a scratch filename prefix for sample stacks per case.
// Needs a debug box for what the mail is about. Runs for a while: in the background, never in CI.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";
import { parseArgs } from "node:util";
import { openLine, readJSON, relayAddress, until, write } from "./adapter.mjs";
import { bench, installBotWords } from "./bench.mjs";
import { realRelay } from "./real-relay.mjs";
import { saveItems } from "./queue-store.mjs";

const { values, positionals: [plan] } = parseArgs({ allowPositionals: true, options: {
  size: { type: "string", default: "small" }, minutes: { type: "string", default: "10" }, settle: { type: "string", default: "4" },
  out: { type: "string" }, quick: { type: "boolean", default: false }, only: { type: "string" },
  busy: { type: "boolean" }, extra: { type: "boolean" }, background: { type: "boolean" } } });
if (values.extra || values.busy || values.background) assert.equal(plan, "night");
if (values.background) assert.equal(process.platform, "darwin");
// (--quick only tries the plan out: its numbers say nothing.)
const minute = values.quick ? 6_000 : 60_000, long = Number(values.minutes) * minute, settling = Number(values.settle) * minute;
const app = { "x-kuvo-from": "app" };
const real = values.size === "real";
const counts = { Studio: real ? 2000 : 20, Lab: real ? 400 : 20, Spare: real ? 100 : 20, Attic: 20, Cabin: 20 };
if (plan === "night" && real) Object.assign(counts, { Studio: 200, Lab: 4600, Spare: 200 });
if (values.extra) Object.assign(counts, { Loft: 20, ...real && { Lab: 4540 } });
const cleanups = [];
const measured = [];
const boxes = {};
const helpers = name => values.busy && name === "Lab" ? ["helperLab", "checksLab"] : ["helper" + name];

const scenario = { name: plan, after: fn => cleanups.push(fn) };
const { computer, relay } = await bench(scenario, { agents: true, relay: data => realRelay({ data }) });

function seed(name, box) {
  const directory = path.join(box.home, "..", "project");
  const folders = [directory];
  fs.mkdirSync(directory, { recursive: true });
  if (real && name === "Studio" && plan !== "night") {
    const git = (...args) => execFileSync("git", ["-c", "user.name=T", "-c", "user.email=t@example.test", ...args], { cwd: directory, stdio: "ignore", env: { ...box.env } });
    git("init", "-q"); write(path.join(directory, "README.md"), "# Project\n"); git("add", "."); git("commit", "-qm", "Start");
    for (let n = 0; n < 270; n++) { const tree = path.join(box.home, "..", "trees", `work-${n}`); git("worktree", "add", "-q", "-b", `work-${n}`, tree); folders.push(tree); }
  }
  const now = Date.now();
  // The receiver has local drafts. Supplying legacy messages.json arrays
  // here would measure its one-time SQLite migration from minute two on.
  const drafts = plan === "night" && name === "Spare";
  // Kuvo sessions started by a lead accept work themselves. Agent-native
  // helpers are read through their parent and only have history here.
  const relationship = n => {
    if (!values.busy || name !== "Lab") return {};
    if (n === 5 || n === 6) {
      const startedBy = "ses_Lab" + (n - 5);
      return { metadata: { kuvo: { startedBy, line: [startedBy], depth: 1 } } };
    }
    return n >= 7 && n < 12 ? { parent: "ses_Lab" + (n - 7) } : {};
  };
  for (let n = 0; n < counts[name]; n++) box.agents.seed(`ses_${name}${n}`, { title: `Review the release changes for project ${n}`, directory: folders[n % folders.length],
    ...relationship(n),
    created: now - (n + 2) * 3_600_000, updated: now - (n + 1) * 3_600_000, finished: plan === "night" && !drafts,
    messages: drafts ? undefined : [{ type: "user", text: `Look at change ${n}.` }, { type: "assistant", content: [{ type: "text", text: "It's right. ".repeat(20) }] }, { type: "idle", outcome: "succeeded" }] });
  for (const helper of helpers(name)) {
    const bot = "bot_" + helper, folder = path.join(box.home, "bots", bot), at = new Date(now).toISOString();
    write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: helper === "checksLab" ? "Checks" : `Helper ${name}`, job: "Reviews releases", look: { color: "mint", shape: "round", face: "calm" }, created: at, updated: at }));
    write(path.join(folder, "session"), "ses_" + helper); write(path.join(folder, "via"), "bridge"); write(path.join(folder, "directory"), folder); write(path.join(folder, "MEMORY.md"), "# Memory\n");
    box.agents.seed("ses_" + helper, { title: "Helper", directory: folder, metadata: { kuvo: { bot } } });
  }
  if (plan === "night") {
    installBotWords(box);
    write(path.join(box.home, "box/approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
  }
  if (plan === "night" && name === "Lab") {
    box.agents.seed("ses_Lab1", { directory, title: "Check changes", permissions: [],
      metadata: { kuvo: { applied: "fullAccess", approval: "fullAccess" } } });
    box.agents.seed("ses_Lab0", { title: "Review the release", directory, created: 1, updated: now, finished: true,
      messages: Array.from({ length: real ? 3000 : 30 }, (_, n) => [
        { type: "user", text: `Review the results of run ${n}.` },
        { type: "assistant", content: [{ type: "text", text: `Read ${n}.` + " All the tests completed successfully.".repeat(30) }] },
        { type: "idle", outcome: "succeeded" },
      ]).flat() });
  }
  if (plan === "night" && name === "Studio") {
    const stamp = { at: now, by: { user: true } };
    saveItems(path.join(box.home, "run/work-queue"), "usr_you", Array.from({ length: real ? 3000 : 30 }, (_, n) => ({
      id: "wqi_" + String(n).padStart(20, "0"), number: n + 1, title: `Check the release on computer ${n}`, owner: "usr_you",
      body: "All conversations and projects are there after the update. ".repeat(10), status: n % 6 ? "done" : "todo",
      sessions: [{ session: "ses_Lab" + n, since: 1, onIt: true }], priority: "normal", order: n, created: stamp, updated: stamp,
    })));
  } else if (name === "Studio") {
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
const selected = situation => !values.only || values.only.split(";").some(part => situation.includes(part));
/** Counts what's said from `action` until `ms` after it. */
async function measure(situation, ms, action = () => {}, report = () => ({})) {
  if (!selected(situation)) return;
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
  const result = { situation, seconds: (to - from) / 1000, ...(note ? { note } : {}), by, ...report(from, to),
    relay: { cpu: after.cpu - before.cpu, disk: after.disk - before.disk, writes: after.writes - before.writes, memory: after.memory } };
  measured.push(result);
  const sum = (dir) => Object.values(by).flatMap(one => Object.values(one[dir])).reduce(([n, b], row) => [n + row[0], b + row[1]], [0, 0]);
  console.log(`${situation}: ${result.seconds.toFixed(0)} s, to the relay ${sum("up").join(" / ")}, from it ${sum("down").join(" / ")}, relay ${result.relay.cpu.toFixed(0)} ms`);
  if (values.out) fs.writeFileSync(values.out, JSON.stringify({ plan, size: values.size, busy: values.busy, extra: values.extra,
    background: values.background, counts, measured }));
}

/** The app open on `name`: the window's own line, with nothing in it but the lists. */
async function opensApp(name, also = {}) {
  const topics = { sessions: "kuvo/setup/sessions/list/events?started=under&changes=rows", runsOn: "kuvo/setup/runs-on/events",
    waiting: "kuvo/setup/waiting/counts/events", computers: "kuvo/computers/events", bots: "kuvo/bots/events", notices: "kuvo/setup/notices/events",
    chats: "kuvo/group_chats/stream", moves: "kuvo/moves/events", here: "kuvo/at-computer/app/events?app=bill",
    settings: "kuvo/app-settings/events?app=bill", queue: "kuvo/work-queue/events?owner=all&counts=1&rows=20", work: "kuvo/work/events",
    usage: "kuvo/agents/api/kuvo/limits/events", ...also };
  if (plan === "night") {
    // The current workspace reads the badge on a waiting count change. It
    // doesn't subscribe to every edit of the Work Queue or to all bot work.
    delete topics.queue;
    delete topics.work;
    topics.sessions += "&bots=apart";
    topics.chats += "?created=1";
    topics.update = "kuvo/box/app/events";
  }
  const line = await openLine(boxes[name].record, "?watch=" + Buffer.from(JSON.stringify(topics)).toString("base64url"), "kuvo/line", app, 6 * 3_600_000);
  assert.equal(line.status, 200);
  const heard = {};
  let id;
  (async () => { try { for await (const said of line.frames()) { id ??= said.hello?.line ?? said.line; if (said.t) heard[said.t] = (heard[said.t] ?? 0) + 1; } } catch { /* closed */ } })();
  const here = await boxes[name].ask("POST", "kuvo/at-computer/app", { app: "bill", offset: 0, state: "here" }, app);
  if (plan === "night") assert.ok(here.status < 300, here.text);
  await until(() => id, "The line said no ID.");
  return { close: line.close, heard, watch: async (more, base = topics) => {
    const changed = await boxes[name].ask("POST", "kuvo/line/watch", { line: id, watch: { ...base, ...more } }, app);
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

/** An agent's turn of about `seconds`. The busy case prints 1,600 lines per command. */
function working(seconds, busy = false) {
  const steps = [];
  const every = busy ? (values.quick ? 1 : 6) : 10;
  for (let second = 0; second < seconds; second++) {
    for (let part = 0; part < 5; part++) steps.push({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: `Reading part ${second}.${part} of the change, which looks right. ` } } }, { wait: 200 });
    if ((second + 1) % every) continue;
    const rawOutput = busy ? Array.from({ length: 1600 }, (_, n) => `test part_${second}::check_${n} passed in ${n % 100} ms\n`).join("") : `ok ${second}\n`.repeat(500);
    steps.push({ update: { sessionUpdate: "tool_call", toolCallId: `call${second}`, kind: "execute", title: "Run the tests", status: "in_progress", rawInput: { command: "npm test" } } },
      { wait: 50 }, { update: { sessionUpdate: "tool_call_update", toolCallId: `call${second}`, status: "completed", rawOutput } });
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

// The relay knows the two ends and frame length. The debug sender knows
// the kind and payload length. Match each frame once in sender order.
function directions(from, to) {
  const paths = {};
  const names = Object.fromEntries(Object.entries(boxes).map(([name, { address }]) => [address.toString("base64url"), name]));
  const mail = Object.fromEntries(Object.entries(boxes).map(([name, box]) =>
    [name, box.mail.filter(row => row.at >= from && row.at < to)]));
  for (const row of relay.heard) {
    if (row.at < from || row.at >= to || !row.up || row.what !== "mail") continue;
    const sender = names[row.who], route = sender + ">" + names[row.to];
    const at = mail[sender]?.findIndex(m => m.bytes + (m.bytes < 126 ? 6 : m.bytes <= 65535 ? 8 : 14) === row.bytes) ?? -1;
    const kind = at < 0 ? "unknown" : mail[sender].splice(at, 1)[0].kind;
    add(paths[route] ??= {}, kind, row.bytes);
  }
  return paths;
}

async function nightWork(index) {
  const { Lab } = boxes;
  const send = async (method, route, body) => {
    const answer = await Lab.ask(method, route, body, app, 60000);
    assert.ok(answer.status < 300, answer.text.slice(0, 200));
    assert.ok(!answer.json?.isError, answer.text.slice(0, 200));
    return answer.json;
  };
  const span = values.quick ? 2 : values.busy ? 48 : 40;
  const sessions = Array.from({ length: values.busy ? 7 : 2 }, (_, n) => "ses_Lab" + n);
  // Don't let the publisher gather every change into a single burst at
  // each end of the minute. The sessions overlap for more than 40 seconds.
  await Promise.all(sessions.map(async (session, n) => {
    // (A pause of its own length: it spreads the starts, nothing is waited for.)
    if (values.busy && !values.quick) await delay(n * 750);
    await prompts("Lab", session, working(span, values.busy));
  }));
  for (const helper of helpers("Lab")) {
    const note = `Check the build for run ${index} on ${helper}`;
    Lab.box.agents.script(note, working(span / 2, values.busy));
    const wakes = "kuvo/wakes/ses_" + helper;
    const added = await send("POST", wakes, { due: Math.floor(Date.now() / 1000) + 3600, note });
    await send("POST", wakes + "/now", { wake: added.wakes.find(row => row.note === note).id });
    await until(() => Lab.box.agents.prompts().some(text => text.includes(note)), "The bot never heard its wake.", 30000);
  }
  await send("POST", "kuvo/agent-tools", { session: "ses_Lab1", operation: "build" + index, name: "run_in_background",
    arguments: { command: "printf 'all checks passed\\n'", note: "Build" } });
  if (values.busy && !values.quick) {
    const active = (await send("GET", "kuvo/agents/api/session/active")).data;
    for (const id of [...sessions, ...helpers("Lab").map(name => "ses_" + name)]) assert.ok(active[id], id + " was not running");
  }
  for (let n = 0; n < 4; n++) {
    // One edit every ten seconds during the turns.
    await delay(values.quick ? 200 : 10000);
    await send("PATCH", "kuvo/work-queue/items/" + (1 + 6 * index), { operation: `check-${index}-${n}`,
      comment: { text: `Run ${index}, part ${n}. ` + "All the checks for this part passed. ".repeat(15) } });
  }
}

const plans = {
  async night() {
    await setUp(["Studio", "Lab", "Spare", ...values.extra ? ["Attic", "Cabin", "Loft"] : []]);
    const { Spare } = boxes;
    const last = "kuvo/work-queue/items/" + (real ? 3000 : 30);
    await until(async () => (await Spare.ask("GET", last, undefined, app)).json?.item, "The queue never arrived.", 120000, 500);
    const opened = await Spare.ask("GET", "kuvo/sessions/ses_Lab0/open?limit=100&since=&outputs=folded", undefined, app, 60000);
    assert.equal(opened.status, 200, opened.text.slice(0, 200));
    const topics = conversation("Lab", "ses_Lab0");
    topics.events += "?changes=append&outputs=folded";
    topics["queue/events"] += "?stops=1";
    const line = await opensApp("Spare");
    await line.watch(topics);
    await until(() => ["events", "sessions", "waiting", "notices", "computers"].every(topic => line.heard[topic]),
      "The conversation and the app's lists never arrived.", 30000);
    if (values.background) execFileSync("/usr/sbin/taskpolicy", ["-b", "-p", String(Spare.run.child.pid)]);
    const cpu = () => execFileSync("ps", ["-o", "time=", "-p", String(Spare.record.pid)], { encoding: "utf8" })
      .trim().split(/[:-]/).reduce((sum, part) => sum * 60 + Number(part), 0);
    const modes = values.busy ? ["conversation", "computers", "away-followed", "hidden", "closed"] : ["conversation", "computers", "hidden", "closed"];
    for (const [index, mode] of modes.entries()) {
      if (mode === "computers" || mode === "hidden") await line.watch({});
      if (mode === "away-followed") await line.watch(topics);
      if (mode === (values.busy ? "away-followed" : "hidden")) {
        const away = await Spare.ask("POST", "kuvo/at-computer/app", { app: "bill", offset: 0, state: "away", since: Date.now() - 600000 }, app);
        assert.ok(away.status < 300, away.text);
      }
      if (mode === "closed") {
        // Detaching alone retains every topic for a two-minute reconnect window.
        await line.watch({}, {});
        line.close();
      }
      // Exclude initial lists and the three-second visibility grace period from each sample.
      await delay(index ? 5000 : settling);
      if (!selected(mode)) continue;
      const before = cpu(), heard = { ...line.heard };
      const sample = process.env.KUVO_TEST_PROFILE;
      const profile = sample && spawn("sample", [String(Spare.record.pid), String(minute / 1000 - 1), "2", "-file", sample + "-" + mode + ".txt"], { stdio: "inherit" });
      const end = profile && new Promise((resolve, reject) => {
        profile.once("error", reject);
        profile.once("exit", resolve);
      });
      await measure(mode, minute, () => nightWork(index), (from, to) => {
        const cost = cpu() - before;
        const local = Object.fromEntries(Object.entries(line.heard).map(([topic, n]) => [topic, n - (heard[topic] ?? 0)]));
        const watching = mode === "conversation" || mode === "away-followed";
        assert.equal(Boolean(local.events), watching);
        if (mode !== "closed") assert.ok(local.sessions && local.notices, "The app stopped hearing changes");
        const report = { cost, directions: directions(from, to), local };
        if (!watching) assert.ok(!report.directions["Lab>Spare"]?.sessionFollow, "A dropped follow still used the relay");
        console.log(mode, JSON.stringify(report));
        return report;
      });
      if (end) assert.equal(await end, 0);
    }
  },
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
  scenario.passed = true;
} catch (error) { failed = error; console.error(error, relay.log().slice(-2000)); for (const [name, one] of Object.entries(boxes)) console.error(name, one.run?.log().slice(-3000)); }
for (const cleanup of cleanups.reverse()) await cleanup();
process.exit(failed ? 1 : 0);
