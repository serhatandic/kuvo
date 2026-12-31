// Three real residents, one scripted agent and a local relay. Every computer
// needs to know who's at work, even with the app closed, for the Work Queue.
import assert from "node:assert/strict";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { existsSync } from "node:fs";
import path from "node:path";
import { boxBinary, openLine, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { saveItems } from "./queue-store.mjs";

test("a long running turn changes the setup lists at its boundaries", { timeout: 120000 }, async t => {
  const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  const { computer, relay } = await bench(t, { agents: true, presenceEvents: true });
  const frames = [], session = "ses_Lab0";
  const machines = await Promise.all(["Studio", "Lab", "Spare"].map(async (name, i) => {
    const box = await computer(name, previous && i === 2 ? boxBinary(previous) : undefined);
    const { member } = seedPeerSetup(box.home, relay.url, i + 1, 3);
    if (previous && i === 2) box.agents.seed("ses_spare", { title: "A chat on Spare" });
    if (i === 1) {
      for (let n = 0; n < 2000; n++) box.agents.seed("ses_Lab" + n, { title: "Review project " + n });
    }
    if (!i) {
      const stamp = { at: 1, by: { user: true } };
      saveItems(path.join(box.home, "run/work-queue"), "usr_you", [{
        id: "wqi_12345678901234567890", number: 1, owner: "usr_you", status: "todo", title: "Check the build",
        priority: "normal", order: 1, updated: stamp, created: stamp, sessions: [{ session, since: 1, onIt: true }],
      }]);
    }
    const run = box.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: run.child.stderr }).on("line", line => {
      const match = line.match(/^relay-frame (setupLists\w*|noticeCopy) (\d+)/);
      if (match) frames.push({ name, kind: match[1], bytes: Number(match[2]) });
    });
    const record = await run.ready(60000);
    const ask = box.connect(record);
    return { ask, box, record, folder: path.join(box.home, "run/peers", member.key) };
  }));
  const [main, lab, spare] = machines;
  const show = status => until(async () => (await Promise.all(machines.map(async ({ ask }) =>
    (await ask("GET", "kuvo/work-queue?owner=all&glance=1")).json?.items?.[0]?.status))).every(s => s === status),
    "Not every computer shows " + status, 30000, 100);
  await show("todo");
  await until(() => [main, spare].every(m => existsSync(path.join(m.folder, "lists-v1.json"))),
    "Lab's list didn't arrive", 30000);
  const notices = await Promise.all([main, spare].map(async ({ record }) => {
    const stream = await openLine(record, "", "kuvo/setup/notices/events", { "x-kuvo-from": "app" }, 90000);
    t.after(() => stream.close());
    const frames = stream.frames();
    assert.equal((await frames.next()).done, false);
    return frames;
  }));
  const steps = [{ until: "begin" }];
  for (let n = 0; n < 12; n++) {
    steps.push({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Checking " + n } } },
      { update: { sessionUpdate: "tool_call", toolCallId: "step" + n, kind: "execute", status: "in_progress",
        title: "Run checks", rawInput: { command: "npm test" } } },
      { wait: 600 }, { update: { sessionUpdate: "tool_call_update", toolCallId: "step" + n, status: "completed", rawOutput: "ok" } },
      { wait: 600 });
  }
  const words = "Run checks on Lab";
  lab.box.agents.script(words, steps);
  frames.length = 0;
  const sent = await lab.ask("POST", `kuvo/sessions/${session}/send`,
    { id: "msg_verify", words, delivery: "steer" }, { "x-kuvo-from": "app" });
  assert.equal(sent.status, 200, sent.text);
  await show("in-progress");
  lab.box.agents.go("begin");
  await show("todo");
  await Promise.all(notices.map(async frames => {
    for await (const page of frames) {
      if (page.notices.some(row => row.notice.data?.session === session)) return;
    }
    assert.fail("The end of the turn never reached notifications");
  }));
  // The disk copy can become visible just before the first inventory's
  // receipt arrives on stderr. Measure from Lab's first edit.
  const first = frames.findIndex(row => row.name === "Lab" && row.kind === "setupListsDelta");
  assert.ok(first >= 0);
  frames.splice(0, first);
  const size = rows => [rows.length, rows.reduce((sum, row) => sum + row.bytes, 0)];
  t.diagnostic(JSON.stringify({ all: size(frames), changes: size(frames.filter(row => row.kind === "setupListsDelta")),
    receipts: size(frames.filter(row => row.kind === "setupListsAck")) }));
  assert.deepEqual(frames.map(row => [row.name, row.kind]), Array(4).fill(["Lab", "setupListsDelta"]));
  assert.ok(size(frames)[1] < 2200, "sent more than the two changes and the notification to each computer");

  if (previous) {
    // The other direction too. Keep the current sidebar open across an
    // edit from an earlier sender and check the row the client receives.
    const app = { "x-kuvo-from": "app" };
    const line = await openLine(main.record, "?changes=rows&started=under&bots=apart", "kuvo/setup/sessions/list/events", app, 30000);
    t.after(() => line.close());
    const changes = line.frames();
    const title = async expected => {
      for (;;) {
        const { done, value } = await changes.next();
        assert.equal(done, false, "The list ended before the change arrived");
        if (value.sessions?.ses_spare?.title === expected) return;
      }
    };
    await title("A chat on Spare");
    const renamed = await spare.ask("POST", "kuvo/sessions/ses_spare/rename", { title: "Ready" }, app);
    assert.equal(renamed.status, 200, renamed.text);
    await title("Ready");
  }
});
