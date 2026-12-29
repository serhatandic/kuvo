// What computers may say to the relay: nothing alone, and little with nobody at work or a conversation
// followed. Over its target a situation fails here, with what was said by kind. The whole bill, with
// real amounts, is `relay-bill.mjs` (docs/architecture/relay-traffic.md). `npm ci` in `relay/` first.
import assert from "node:assert/strict";
import fs from "node:fs";
import { createHash } from "node:crypto";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { openLine, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { realRelay } from "./real-relay.mjs";

const app = { "x-kuvo-from": "app" };
const skip = !fs.existsSync(fileURLToPath(new URL("../../relay/node_modules", import.meta.url))) && "npm ci in relay/ first";
const own = t => bench(t, { agents: true, relay: data => realRelay({ data }) });

test("a computer alone says nothing to the relay", { timeout: 180000, skip }, async t => {
  const { computer, relay } = await own(t);
  const box = await computer("Studio"), record = await box.start().ready();
  // Count late connection attempts both after startup and after the app starts listening.
  await delay(30000);
  // With the app open on it too.
  const line = await openLine(record, "?watch=" + Buffer.from(JSON.stringify({ sessions: "kuvo/setup/sessions/list/events", computers: "kuvo/computers/events", limits: "kuvo/agents/api/kuvo/limits/events" })).toString("base64url"), "kuvo/line", app, 120000);
  assert.equal(line.status, 200);
  await delay(45000);
  line.close();
  assert.deepEqual(relay.heard, []);
});

test("two computers stay within what they may say at rest and while one follows the other's conversation", { timeout: 480000, skip }, async t => {
  const { computer, relay } = await own(t);
  const studio = await computer("Studio"), lab = await computer("Lab"), kinds = [];
  let writes = 0;
  const start = async box => {
    const run = box.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: run.child.stderr }).on("line", text => { const kind = text.match(/^relay-frame (\S+)/)?.[1]; if (kind) kinds.push(kind); if (text.startsWith("mail-numbers ")) writes++; });
    const record = await run.ready();
    return { record, ask: box.connect(record) };
  };
  const main = await start(studio), setup = (await main.ask("GET", "kuvo/setup")).json;
  const code = await main.ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(code.status, 201, code.text);
  await until(() => relay.lease(setup.setup), "the main never claimed its lease", 30000);
  const joined = await lab.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  lab.agents.seed("ses_far", { title: "Far", messages: [{ type: "user", text: "Hello" }, { type: "assistant", content: [{ type: "text", text: "Hi." }] }, { type: "idle", outcome: "succeeded" }] });
  const other = await start(lab), key = (await other.ask("GET", "kuvo/setup")).json.you.key;
  await until(async () => (await main.ask("GET", `kuvo/peer-session/${key}/ses_far/location`, undefined, app)).json?.place === "agents", "Studio never heard of Lab's conversation", 30000);
  // (Joining is told all round first.)
  await delay(100000);

  const within = async (situation, seconds, most) => {
    const from = relay.heard.length, before = kinds.length, kept = writes;
    await delay(seconds * 1000);
    const up = relay.heard.slice(from).filter(row => row.up && row.what !== "connection");
    const requests = up.filter(row => row.what.startsWith("/")), messages = up.filter(row => !row.what.startsWith("/"));
    const said = { messages: messages.length, requests: requests.length, bytes: up.reduce((sum, row) => sum + row.bytes, 0) };
    const by = {};
    for (const kind of [...messages.map(row => row.what), ...requests.map(row => row.what), ...kinds.slice(before)]) by[kind] = (by[kind] ?? 0) + 1;
    t.diagnostic(`${situation}: ${JSON.stringify(said)}, the mail's numbers written ${writes - kept} times`);
    for (const [what, limit] of Object.entries(most)) assert.ok(said[what] <= limit, `${situation}: ${said[what]} ${what} in ${seconds} s, at most ${limit}\n${JSON.stringify(by)}`);
  };
  // About 240 messages an hour from each, the main's lease among them: it goes on its connection, in
  // place of an answer to a ping. (One request: a renewal not answered in time is asked for that way.)
  const resting = writes;
  await within("at rest", 120, { messages: 22, requests: 1, bytes: 12_000 });
  assert.equal(writes, resting, "computers at rest write nothing of the mail between them");

  const topics = Object.fromEntries(["events", "asks/events", "queue/events", "suggestion/events"].map(what => [what, `kuvo/peer-session/${key}/ses_far/${what}`]));
  topics["queue/events"] += "?stops=1";
  const line = await openLine(main.record, "?watch=" + Buffer.from(JSON.stringify(topics)).toString("base64url"), "kuvo/line", app, 400000);
  assert.equal(line.status, 200);
  let heard = "";
  (async () => { try { for await (const event of line.frames()) heard += JSON.stringify(event); } catch { /* closed */ } })();
  await until(() => heard.includes("server.connected"), "the conversation was never followed", 20000);
  // Let the initial snapshots finish before measuring the cost of keeping the follow open.
  await delay(5000);
  await within("a quiet conversation followed", 60, { messages: 18, requests: 1, bytes: 9_000 });

  // Words five times a second come twice a second.
  lab.agents.script("talk", Array.from({ length: 220 }, (_, n) => [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: `Part ${n} looks right. ` } } }, { wait: 200 }]).flat());
  const sent = await other.ask("POST", "kuvo/agents/api/session/ses_far/prompt", { id: "msg_talk", text: "talk" }, app);
  assert.ok(sent.status < 300, sent.text);
  await until(() => heard.includes("Part 10 looks"), "no word came", 20000);
  await within("an agent at work in it", 30, { messages: 80, requests: 1, bytes: 44_000 });
  line.close();
});

test("no queued draft is sent while the relay says its owner is away", { timeout: 780000, skip }, async t => {
  const { computer, relay } = await own(t);
  const listing = await computer("Listing"), owner = await computer("Owner");
  const sender = listing.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
  const requests = [];
  createInterface({ input: sender.child.stderr }).on("line", line => {
    if (line.startsWith("relay-frame workQueue.ownerRequest ")) requests.push(line);
  });
  const primary = listing.connect(await sender.ready());
  const setup = (await primary("GET", "kuvo/setup")).json.setup;
  const code = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(code.status, 201, code.text);
  await until(() => relay.lease(setup), "the main claimed its lease", 30000);
  const joined = await owner.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  const session = "ses_away_relay";
  owner.agents.seed(session, { directory: owner.home });
  const run = owner.start(), ask = owner.connect(await run.ready());
  const key = (await ask("GET", "kuvo/setup")).json.you.key;
  const reach = async () => (await primary("GET", "kuvo/computers", undefined, app)).json?.computers?.find(row => row.key === key)?.reach;
  await until(async () => (await primary("GET", "kuvo/sessions/"+session+"/submissions?scope=1", undefined, app)).json?.currentOwner === key,
    "the sender learned the session's owner", 30000);
  await run.stop();
  await until(async () => await reach() === "away", "the owner left the real relay", 30000);
  const from = relay.heard.length, started = performance.now();
  const operations = [], ids = [];
  for (let i = 0; i < 10; i++) {
    const id = "msg_custody"+i;
    const text = Array.from({length:192}, (_, n) => createHash("sha256").update([id,n].join("-")).digest("hex")).join(" ").slice(0,12*1024);
    const saved = await primary("POST", "kuvo/sessions/"+session+"/delivery?computer="+key, { id, text, message:{} }, app);
    assert.equal(saved.status, 202, saved.text);
    operations.push(saved.json.operation);
    ids.push(id);
  }
  const duration = process.env.KUVO_TEST_CUSTODY_TEN_MINUTES ? 600000 : 30000;
  // Measure the delivery timer while the production relay reports the owner absent.
  await delay(Math.max(0, duration - (performance.now() - started)));
  const frames = relay.heard.slice(from).filter(row => row.up && row.what === "mail");
  const large = frames.filter(row => row.bytes > 8192);
  assert.equal(requests.length, 0, "no delivery attempts after a departure");
  assert.ok(!frames.some(row => row.bytes === 23), "no empty 17-byte send plus six WebSocket bytes");
  t.diagnostic("ordinary away "+JSON.stringify({duration, frames:frames.length, bytes:frames.reduce((n,f)=>n+f.bytes,0), large:large.length, sample:frames.slice(0,8).map(f=>f.bytes)}));
  const record = await owner.start().ready();
  await until(async () => (await Promise.all(operations.map(op => primary("GET", "kuvo/data/messages/"+op, undefined, app)))).every(reply => reply.json?.status === "committed"),
    "the sender received the decisions on return", 90000, 200);
  await until(async () => (await owner.agents.users(record, session)).length >= ids.length, "the ten messages arrived", 30000);
  assert.deepEqual(await owner.agents.users(record, session), ids);
  assert.equal(large.length, 0);
});
