// Joining a used computer is not a setup merge. The real residents communicate through the
// fixture relay, and the joining computer retains its own work in its own home.
import { readSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import test from "node:test";
import path from "node:path";
import { existsSync, readFileSync } from "node:fs";
import { until, write, readJSON, openLine, queueReady } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { savedState } from "./queue-store.mjs";

const app = { "x-kuvo-from": "app" };
const items = "kuvo/work-queue/items";

for (const existingMember of [false, true]) {
  test(`a used computer joins ${existingMember ? "two computers" : "a standalone main"} and can rejoin after new work`, { timeout: 150000 }, async t => {
    const { computer, leases } = await bench(t, { agents: true });
    const a = await computer("Studio");
    const c = await computer("Lab");
    const mainRecord = await a.start().ready();
    const main = a.connect(mainRecord);
    await queueReady(main);
    const initial = (await main("GET", "kuvo/setup")).json;
    const invite = async () => {
      const code = await main("POST", "kuvo/computers/add/code", {}, app);
      assert.equal(code.status, 201, code.text);
      await until(() => leases.leaseFor(initial.setup), "The main did not claim its lease.");
      return code.json.code;
    };
    let usedCode;
    if (existingMember) {
      const b = await computer("Desk");
      usedCode = await invite();
      const joined = await b.join(usedCode);
      assert.equal(joined.code, 0, joined.log);
      await b.start().ready();
    }
    const add = async (call, title, more = {}) => {
      const made = await call("POST", items, { title, operation: title.replaceAll(" ", "-"), ...more }, app);
      assert.equal(made.status, 200, made.text);
      return made.json.item.id;
    };
    const get = async (call, id) => (await call("GET", items + "/" + id)).json?.item;
    const numbered = (call, id) => until(async () => {
      const row = await get(call, id);
      return row?.number && row;
    }, "An item was not numbered", 30000);
    const labels = "kuvo/work-queue/labels";
    const label = async (call, body) => {
      const reply = await call("POST", labels, body, app);
      assert.equal(reply.status, 200, reply.text);
      return reply.json.label;
    };
    const mainLabel = await label(main, { add: "Studio label", color: "sky" });
    await label(main, { change: mainLabel.id, name: "Shared" });
    const personality = async (call, name, description) => {
      const reply = await call("POST", "kuvo/personalities", { name, description }, app);
      assert.equal(reply.status, 200, reply.text);
      return reply.json.id;
    };
    const mainPersonality = await personality(main, "Patient", "Studio's words");
    const install = async (call, title, url, headers) => {
      const reply = await call("POST", "kuvo/marketplace/apps/custom", { title, url, auth: "open", ...(headers && {headers}) }, app);
      assert.equal(reply.status, 200, reply.text);
      return reply.json.id;
    };
    const mainApp = await install(main, "Shared docs", "https://studio.example.com/mcp");
    const original = await numbered(main, await add(main, "Studio original"));
    const session = "ses_JoiningWork";
    const bot = "bot_joiningwork";
    const folder = path.join(c.home, "bots", bot);
    write(path.join(c.home, "bin", "bot-words.json"), readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
    c.agents.seed(session, { title: "Lab conversation", directory: c.home });
    c.agents.seed("ses_JoiningBot", { title: "Lab bot", directory: folder });
    write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Lab bot", job: "Read notes", look: { color: "sky", shape: "gem", face: "wink" }, created: "2026-10-01T09:00:00Z", updated: "2026-10-01T09:00:00Z" }));
    write(path.join(folder, "session"), "ses_JoiningBot");
    write(path.join(folder, "MEMORY.md"), "My own work");
    let running = c.start();
    let local = c.connect(await running.ready());
    await queueReady(local);
    const labLabel = await label(local, { add: "Lab label", color: "mint" });
    await label(local, { change: labLabel.id, name: "Shared" });
    const ownLabel = await label(local, { add: "Only Lab" });
    const labPersonality = await personality(local, "Patient", "Lab's words");
    const uniquePersonality = await personality(local, "Lab observer", "Observe the lab.");
    assert.equal(await install(local, "Shared docs", "https://lab.example.com/mcp"), mainApp);
    const headers = existingMember ? Object.fromEntries(Array.from({length: 5}, (_, index) => ["x-fixture-" + index, "a".repeat(7000)])) : undefined;
    const labApp = await install(local, "Lab docs", "https://unique.example.com/mcp", headers);
    const personal = await local("PATCH", "kuvo/bots/" + bot, { personality: labPersonality }, app);
    assert.equal(personal.status, 200, personal.text);
    const first = await numbered(local, await add(local, "Lab first", {
      labels: [labLabel.id, ownLabel.id],
      files: [{ name: "notes.txt", uri: "data:text/plain;base64," + Buffer.from("Lab file").toString("base64") }],
    }));
    const linked = await local("PATCH", items + "/" + first.id, { assignee: { kind: "bot", id: bot } }, app);
    assert.equal(linked.status, 200, linked.text);
    const second = await numbered(local, await add(local, "Lab second", { body: `🪴 See #${first.number}. Code: \`#${first.number}\`. gh:local/repo#${first.number}` }));
    await running.stop();
    if (usedCode) {
      const refused = await c.join(usedCode);
      assert.equal(refused.code, 1, refused.log);
      running = c.start();
      local = c.connect(await running.ready());
      await queueReady(local);
      assert.equal((await get(local, first.id)).number, first.number);
      assert.ok((await local("GET", labels)).json.labels.some(row => row.id === labLabel.id));
      assert.equal((await local("GET", "kuvo/personalities")).json.personalities.find(row => row.id === labPersonality).description, "Lab's words");
      await running.stop();
    }
    const joined = await c.join(await invite());
    assert.equal(joined.code, 0, joined.log);
    running = c.start();
    local = c.connect(await running.ready());
    await queueReady(local);
    const moved = await numbered(main, first.id);
    const movedSecond = await numbered(main, second.id);
    assert.notEqual(moved.number, original.number);
    assert.ok(movedSecond.number > moved.number);
    assert.equal(movedSecond.body, `🪴 See #${moved.number}. Code: \`#${first.number}\`. gh:local/repo#${first.number}`);
    assert.equal((await get(main, original.id)).number, original.number);
    assert.deepEqual(new Set(moved.labels), new Set([mainLabel.id, ownLabel.id]));
    assert.equal((await main("GET", items + "/" + first.id + "/files/notes.txt")).text, "Lab file");
    const shared = (await main("GET", labels)).json.labels;
    assert.deepEqual(shared.find(row => row.name === "Shared"), { ...mainLabel, name: "Shared" });
    assert.ok(shared.some(row => row.id === ownLabel.id));
    const personalities = (await main("GET", "kuvo/personalities")).json.personalities;
    assert.equal(personalities.find(row => row.name === "Patient").description, "Studio's words");
    assert.ok(personalities.some(row => row.id === uniquePersonality));
    const installed = readSetup(path.join(a.home, "run/link.json")).shared.marketplaceInstallations.value.apps;
    assert.equal(installed.find(row => row.id === mainApp).url, "https://studio.example.com/mcp");
    assert.equal(installed.find(row => row.id === labApp).url, "https://unique.example.com/mcp");
    if (headers) assert.deepEqual(installed.find(row => row.id === labApp).headers, headers);
    assert.equal(readJSON(path.join(folder, "bot.json")).personality, mainPersonality);
    await until(() => savedState(path.join(c.home, "run/work-queue"), "moved"), "The move was not acknowledged.");
    await until(async () => (await main("GET", "kuvo/bots")).json?.elsewhere?.some(row => row.id === bot), "Studio did not list Lab's bot.", 30000);
    assert.equal(readFileSync(path.join(folder, "MEMORY.md"), "utf8"), "My own work");
    await until(async () => (await local("GET", "kuvo/sessions/list")).json?.sessions?.[session], "Lab lost its conversation");
    const key = (await local("GET", "kuvo/setup")).json.you.key;
    assert.ok(moved.sessions.some(link => link.session === "ses_JoiningBot" && link.computer === key), JSON.stringify(moved.sessions));
    const removed = await main("POST", `kuvo/computers/${key}/unlink`, { operation: Buffer.alloc(16, 54).toString("base64url") }, app);
    assert.equal(removed.status, 200, removed.text);
    await until(() => {
      const state = readSetup(path.join(c.home, "run/link.json"));
      return state.setup?.role === "primary" && !state.localUnlink;
    }, "Lab did not finish unlinking.", 30000);
    // A released computer starts its own queue; the old main's read copy isn't a queue to import.
    await until(async () => (await local("GET", "kuvo/work-queue?owner=all&glance=1")).json?.items?.length === 0, "Lab kept the old main's queue.");
    assert.ok((await local("GET", "kuvo/personalities")).json.personalities.some(row => row.id === mainPersonality));
    const wakes = "kuvo/wakes/ses_JoiningBot";
    const note = "Follow up after unlink";
    c.agents.script("[Wake-up] " + note, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Checked." } } }]);
    const wake = await local("POST", wakes, { due: Math.floor(Date.now() / 1000) + 3600, note }, app);
    assert.equal(wake.status, 200, wake.text);
    const sent = await local("POST", wakes + "/now", { wake: wake.json.wakes.find(row => row.note === note).id }, app);
    assert.equal(sent.status, 200, sent.text);
    await until(() => c.agents.prompts().some(prompt => prompt.includes(note)), "Lab's bot did not receive its wake after unlink.", 25000);
    const later = await numbered(local, await add(local, "New after unlink"));
    await running.stop();
    const rejoined = await c.join(await invite());
    assert.equal(rejoined.code, 0, rejoined.log);
    local = c.connect(await c.start().ready());
    await numbered(main, later.id);
    await until(() => savedState(path.join(c.home, "run/work-queue"), "moved"), "The second move was not acknowledged.");
    assert.equal((await get(main, first.id)).number, moved.number);
    assert.equal((await get(main, second.id)).number, movedSecond.number);
    assert.equal((await get(main, original.id)).number, original.number);
    const listed = (await main("GET", "kuvo/work-queue?owner=all&glance=1")).json.items;
    assert.deepEqual(new Set(listed.map(item => item.id)), new Set([original.id, first.id, second.id, later.id]));
    assert.equal(listed.length, 4);
    assert.ok((await local("GET", "kuvo/sessions/list")).json?.sessions?.[session]);
    const newKey = (await local("GET", "kuvo/setup")).json.you.key;
    assert.notEqual(newKey, key);
    await until(async () => (await get(main, first.id)).sessions.some(link => link.session === "ses_JoiningBot" && link.computer === newKey), "The original link did not follow Lab back into the setup.");
    const line = await openLine(mainRecord, "", "kuvo/setup/sessions/list/events", app, 30000);
    try {
      for await (const frame of line.frames()) {
        if (frame.sessions?.[session]) return;
      }
      assert.fail("Studio did not list Lab's conversation.");
    } finally { line.close(); }
  });
}

test("a computer still in another setup is told to unlink first", { timeout: 60000 }, async t => {
  const { computer, leases } = await bench(t);
  const a = await computer("Studio");
  const b = await computer("Desk");
  const c = await computer("Lab");
  const main = a.connect(await a.start().ready());
  const running = b.start();
  const other = b.connect(await running.ready());
  const code = async call => {
    const setup = (await call("GET", "kuvo/setup")).json.setup;
    const reply = await call("POST", "kuvo/computers/add/code", {}, app);
    assert.equal(reply.status, 201, reply.text);
    await until(() => leases.leaseFor(setup), "No lease for installer code");
    return reply.json.code;
  };
  const joined = await c.join(await code(other));
  assert.equal(joined.code, 0, joined.log);
  const own = readSetup(path.join(c.home, "run/link.json"));
  const target = await code(main);
  const refused = await c.join(target);
  assert.equal(refused.code, 1, refused.log);
  assert.match(refused.log, /Lab is part of another setup\. Unlink it there first/);
  assert.deepEqual(readSetup(path.join(c.home, "run/link.json")), own);
  await running.stop();
  const primary = await b.join(target);
  assert.equal(primary.code, 1, primary.log);
  assert.match(primary.log, /Desk is part of another setup\. Unlink it there first/);
  const desk = b.connect(await b.start().ready());
  const lab = c.start();
  const local = c.connect(await lab.ready());
  const key = (await local("GET", "kuvo/setup")).json.you.key;
  const released = await desk("POST", `kuvo/computers/${key}/unlink`, {}, app);
  assert.equal(released.status, 200, released.text);
  await until(() => {
    const state = readSetup(path.join(c.home, "run/link.json"));
    return state.setup?.role === "primary" && !state.localUnlink;
  }, "Lab did not finish unlinking from Desk.", 30000);
  await lab.stop();
  const rejoined = await c.join(target);
  assert.equal(rejoined.code, 0, rejoined.log);
  assert.equal(readSetup(path.join(c.home, "run/link.json")).setup.id, (await main("GET", "kuvo/setup")).json.setup);
});
