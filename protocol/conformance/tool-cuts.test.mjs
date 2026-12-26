// A tool call that changes something is claimed on disk before anything is done. Kuvo stopped at
// any step, the same call many times at once, or a claim that can't be saved: it's done once or not
// at all, and what's said when it's sent again is true.
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { bench } from "./bench.mjs";
import { boxBinary, until, write } from "./adapter.mjs";
import { doneRow, madeByNewer, madeByThis } from "./done-store.mjs";

const key = nonce => crypto.createHash("sha256").update(JSON.stringify([JSON.stringify(["tool", "kuvo/agent-tools", "ses_lead"]), nonce])).digest("base64url");
const WAKE = { when: "+2h", note: "Look again." };
async function labWith(t) {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Lab");
  const directory = path.join(lab.home, "..", "work");
  fs.mkdirSync(directory, { recursive: true });
  for (const [id, title] of [["ses_lead", "Lead"], ["ses_target", "Target"]]) lab.agents.seed(id, { title, directory });
  return lab;
}
const caller = ask => (name, args, operation) =>
  ask("POST", "kuvo/agent-tools", { name, arguments: args, session: "ses_lead", ...(operation ? { operation } : {}) });
const wakes = async tool => (await tool("list_wake_ups", {})).json.text.split("\n").filter(line => line.includes(WAKE.note)).length;
/** The call reaches a Kuvo that stops at `step`; then the next one. */
async function cutAt(lab, step, name, args, operation) {
  const first = lab.start(undefined, { KUVO_TEST_SEND_STOP: step });
  const tool = caller(lab.connect(await first.ready()));
  await assert.rejects(tool(name, args, operation), "it stopped in the middle");
  await first.exited;
  const record = await lab.start().ready();
  return Object.assign(caller(lab.connect(record)), { record });
}

for (const [step, times] of [["tool-claimed", 0], ["tool-done", 1]])
  test(`a wake-up cut short at ${step} isn't set again, and it's said that it isn't known`, { timeout: 90000 }, async t => {
    const lab = await labWith(t);
    const tool = await cutAt(lab, step, "schedule_wake_up", WAKE, "wake-cut");
    for (let again = 0; again < 2; again++) {
      const said = await tool("schedule_wake_up", WAKE, "wake-cut");
      assert.equal(said.status, 200, said.text);
      assert.deepEqual(said.json, { text: "It isn't known whether this went through: Kuvo stopped while doing it, or is still at it. See list_wake_ups before you try again.", isError: true });
    }
    assert.equal(await wakes(tool), times);
    assert.equal((await tool("schedule_wake_up", WAKE, "wake-next")).json.isError, false);
    assert.equal(await wakes(tool), times + 1);
  });

for (const step of ["tool-claimed", "tool-done"])
  test(`a message cut short at ${step} reaches its conversation once`, { timeout: 90000 }, async t => {
    const lab = await labWith(t);
    const args = { to: "ses_target", text: "Look at this." };
    const tool = await cutAt(lab, step, "send_message", args, "send-cut");
    const said = await until(async () => {
      const said = await tool("send_message", args, "send-cut");
      return said.status !== 503 && said;
    }, "the message never went");
    assert.equal(said.status, 200, said.text);
    assert.equal(said.json.isError, false, said.json.text);
    assert.deepEqual((await tool("send_message", args, "send-cut")).json, said.json);
    await until(() => lab.agents.prompts().some(text => text.includes(args.text)), "it never reached its agent");
    const rows = (await lab.agents.rows(tool.record, "ses_target")).filter(row => row.type === "user" && row.text.includes(args.text));
    assert.equal(rows.length, 1);
    assert.equal(lab.agents.prompts().filter(text => text.includes(args.text)).length, 1);
  });

for (const step of ["tool-claimed", "tool-done"])
  test(`a start cut short at ${step} makes one session`, { timeout: 90000 }, async t => {
    const lab = await labWith(t);
    const args = { chat: true, title: "One", task: "Do it." };
    const tool = await cutAt(lab, step, "start_session", args, "start-cut");
    const said = await until(async () => {
      const said = await tool("start_session", args, "start-cut");
      return said.status !== 503 && said;
    }, "the start never ended");
    assert.match(said.json.text, /^Started "One"/);
    const folder = path.join(lab.home, "agents", "sessions");
    const made = fs.readdirSync(folder).filter(id => fs.existsSync(path.join(folder, id, "session.json")) &&
      JSON.parse(fs.readFileSync(path.join(folder, id, "session.json"), "utf8")).title === "One");
    assert.equal(made.length, 1);
    await until(() => lab.agents.prompts().some(text => text.includes(args.task)), "its task never reached it");
    assert.equal(lab.agents.prompts().filter(text => text.includes(args.task)).length, 1);
  });

test("the same call twenty times at once is done once, and each gets its answer", { timeout: 60000 }, async t => {
  const lab = await labWith(t);
  const tool = caller(lab.connect(await lab.start().ready()));
  const all = await Promise.all(Array.from({ length: 20 }, () => tool("schedule_wake_up", WAKE, "wake-many")));
  assert.match(all[0].json.text, /^Scheduled /);
  for (const each of all) assert.deepEqual([each.status, each.json], [200, all[0].json]);
  assert.equal(await wakes(tool), 1);
  assert.equal((await tool("schedule_wake_up", { ...WAKE, when: "+3h" }, "wake-many")).status, 409);
});

test("a tool whose claim can't be saved does nothing, says so, and works once it can", { timeout: 60000 }, async t => {
  const lab = await labWith(t);
  const first = lab.start();
  assert.equal((await caller(lab.connect(await first.ready()))("schedule_wake_up", WAKE, "wake-first")).json.isError, false);
  await first.stop();
  madeByNewer(lab.home);
  const second = lab.start();
  let tool = caller(lab.connect(await second.ready()));
  const refused = await tool("schedule_wake_up", WAKE, "wake-unsaved");
  assert.equal(refused.status, 500, refused.text);
  assert.match(refused.json.message, /^Nothing was done: /);
  assert.equal(await wakes(tool), 1);
  await second.stop();
  madeByThis(lab.home);
  tool = caller(lab.connect(await lab.start().ready()));
  assert.equal((await tool("schedule_wake_up", WAKE, "wake-unsaved")).json.isError, false);
  assert.equal(await wakes(tool), 2);
  assert.ok(doneRow(lab.home, "tool", key("wake-unsaved")).at);
});
