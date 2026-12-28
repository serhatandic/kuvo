// What computers may say to the relay: nothing alone, and little with nobody at work or a conversation
// followed. Over its target a situation fails here, with what was said by kind. The whole bill, with
// real amounts, is `relay-bill.mjs` (docs/architecture/relay-traffic.md). `npm ci` in `relay/` first.
import assert from "node:assert/strict";
import fs from "node:fs";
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
