// Open the captured beta's OpenCode inventory and paused agent queue without
// starting an engine. The resident reads saved conversations as today's app does.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, localRelay, privateHome, request, scratch, startBox, until } from "./adapter.mjs";
import { generateCurrent } from "./compat/generate.mjs";
import { opencodePid } from "./opencode-model.mjs";

test("the recorded beta sessions and saved queue open through the resident", {
  skip: process.platform === "win32" && "The captured macOS home has Unix paths.",
  timeout: 60000,
}, async t => {
  const root = fs.realpathSync(scratch());
  const { home, env } = generateCurrent(path.join(root, "source"));
  privateHome(home);
  const relay = await localRelay();
  let box;
  t.after(async () => {
    await box?.stop();
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 });
  });
  box = startBox({ binary: boxBinary(), home, env: { ...env, PATH: "/usr/bin:/bin", KUVO_TEST_PATH_ONLY: "1" }, relay });
  const resident = await box.ready();
  const get = async route => {
    const reply = await request(resident, "GET", route);
    assert.equal(reply.status, 200, reply.text);
    return reply.json;
  };
  // The saved letter expired during the time away, so its failure belongs behind
  // the original queued message, not in place of it (also checked on disk in compat.test).
  const queue = await until(async () => {
    const read = await get("kuvo/sessions/ses_golden/queue");
    return read.waiting.length >= 2 && read;
  }, "The expired letter's failure never reached the paused queue.");
  assert.equal(queue.paused, true);
  assert.deepEqual(queue.held, []);
  assert.equal(queue.waiting.length, 2);
  assert.equal(queue.waiting[0].id, "msg_goldenqueued");
  assert.equal(queue.waiting[0].text, "Keep this queued message.");
  assert.match(queue.waiting[1].text, /\[Not delivered\].*two days of trying/);

  const expected = ["plain", "in worktree", "chat (fork #1)", "git edit", "chat"];
  let latest;
  const listed = await until(async () => {
    const read = await get("kuvo/sessions/list");
    latest = Object.values(read.sessions ?? {}).map(row => row.title);
    return expected.every(title => latest.includes(title)) && read.sessions;
  }, () => `The saved OpenCode conversations never reached the session list: ${JSON.stringify(latest)}`);
  for (const title of expected) {
    assert.ok(Object.values(listed).some(row => row.title === title), `Missing saved conversation: ${title}`);
  }
  assert.equal(opencodePid(home), undefined, "Reading the saved inventory must not start OpenCode.");
});
