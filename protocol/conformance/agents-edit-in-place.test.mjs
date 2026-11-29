// A queued message edited in its place (`queue.edit`), on every coding agent: it keeps its id and
// its place, an edit from an older revision is refused, and the agent hears it once, as edited,
// never as first written. One delivered before the edit says so. The Rust resident, its queue
// and its agent adapters run for real, with each agent's scripted stand-in.
import assert from "node:assert/strict";
import test from "node:test";
import path from "node:path";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { headers, result, scriptedClaude, streams, texts } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { scriptedCursor } from "./cursor.mjs";

const skip = boxBinary().typescript && "Edit in place (queue.edit) came after the TypeScript box was frozen.";
const target = "ses_editTarget";
const FIRST = "As first written";
const EDITED = "As edited in place";
const route = (suffix = "") => `kuvo/sessions/${target}/queue${suffix}`;
const call = (fixture, method, suffix, body) => request(fixture.listener, method, route(suffix), body, headers);
const seed = (fixture, seedOne) => {
  const directory = path.join(fixture.home, "projects", target);
  write(path.join(directory, "notes.txt"), "");
  seedOne(target, { directory });
};

/** A turn under way, two messages queued behind it; the second edited in its place; the turn ends. */
async function editsInPlace(fixture, { heard, end }) {
  await until(async () => texts(await fixture.rows(target)).join("").includes("Working"), "The turn didn't start");
  for (const [id, words] of [["msg_queuedBefore", "Before it"], ["msg_queuedEdit", FIRST]]) {
    const sent = await request(fixture.listener, "POST", `kuvo/sessions/${target}/send`, { id, words, delivery: "queue" }, headers);
    assert.equal(sent.status, 200, sent.text);
  }
  const opened = await call(fixture, "GET", "/msg_queuedEdit/edit");
  assert.equal(opened.status, 200, opened.text);
  assert.equal(opened.json.words, FIRST);
  assert.equal(opened.json.revision, 0);
  const saved = await call(fixture, "POST", "/msg_queuedEdit/edit", { words: EDITED, revision: 0 });
  assert.equal(saved.status, 200, saved.text);
  assert.deepEqual(saved.json.edited, { id: "msg_queuedEdit", revision: 1 });
  // (The box reads its view of the line in the background: asked again until it has one.)
  const listed = await until(async () => {
    const read = await call(fixture, "GET", "?items=1");
    return read.status === 200 && read.json.items?.some(item => item.revision) && read;
  }, "The queue never listed the edit");
  assert.deepEqual(listed.json.items.map(item => [item.id, item.words, item.delivery, item.revision ?? 0]),
    [["msg_queuedBefore", "Before it", "queue", 0], ["msg_queuedEdit", EDITED, "queue", 1]]);
  const stale = await call(fixture, "POST", "/msg_queuedEdit/edit", { words: "From the older revision", revision: 0 });
  assert.equal(stale.status, 409, stale.text);
  assert.equal(stale.json.revision, 1);
  end();
  await until(() => heard(EDITED) === 1, () => "The edited message never reached the agent: " + (fixture.log?.() ?? ""), 30000);
  assert.equal(heard("Before it"), 1);
  assert.equal(heard(FIRST), 0, "It went as first written too");
  const late = await call(fixture, "POST", "/msg_queuedEdit/edit", { words: "Too late", revision: 1 });
  assert.equal(late.status, 404, late.text);
  assert.equal(late.json.delivered, true, late.text);
  assert.equal(heard(EDITED), 1, "It went twice");
}

const acpWords = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
for (const [name, provider] of Object.entries(providers)) {
  test(`${name}: a queued message edited in its place goes once, as edited`, { skip, timeout: 90000 }, async t => {
    const acp = await scriptedAcp({ names: [name], grok: name === "grok", agy: name === "agy" });
    t.after(() => acp.close());
    seed(acp, (id, options) => acp.seed(id, provider, options));
    await acp.start();
    acp.script("First task", [acpWords("Working"), { until: "turn-ended" }, acpWords("Done.")]);
    acp.script("Before it", [acpWords("Heard before.")]);
    acp.script(EDITED, [acpWords("Heard the edit.")]);
    await acp.prompt(target, "First task");
    const heard = text => acp.sent("session/prompt").filter(message => JSON.stringify(message.params.prompt).includes(text)).length;
    await editsInPlace(acp, { heard, end: () => acp.go("turn-ended") });
  });
}

test("Claude Code: a queued message edited in its place goes once, as edited", { skip, timeout: 90000 }, async t => {
  const claude = await scriptedClaude();
  t.after(() => claude.close());
  seed(claude, (id, options) => claude.seed(id, { ...options, model: "default" }));
  claude.script("First task", [...streams("$UUID", [{ type: "text", text: "Working" }]), { until: "end" }, result(["$UUID"])]);
  claude.script("Before it", [result(["$UUID"])]);
  claude.script(EDITED, [result(["$UUID"])]);
  await claude.start();
  await claude.prompt(target, "First task");
  const heard = text => claude.heard().filter(row => row.type === "user" && JSON.stringify(row.message.content).includes(text)).length;
  await editsInPlace(claude, { heard, end: () => claude.go("end") });
});

test("Codex: a queued message edited in its place goes once, as edited", { skip, timeout: 90000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  seed(codex, (id, options) => codex.seed(id, options));
  codex.script("First task", [["item/completed", { item: { type: "agentMessage", id: "working", text: "Working" } }], { until: "end" }]);
  codex.script("Before it", [["item/completed", { item: { type: "agentMessage", id: "before", text: "Heard before." } }]]);
  codex.script(EDITED, [["item/completed", { item: { type: "agentMessage", id: "edited", text: "Heard the edit." } }]]);
  await codex.start();
  await codex.prompt(target, "First task");
  const heard = text => codex.sent("turn/start").filter(message => JSON.stringify(message.params).includes(text)).length;
  await editsInPlace(codex, { heard, end: () => codex.go("end") });
});

test("Cursor: a queued message edited in its place goes once, as edited", { skip, timeout: 90000 }, async t => {
  const cur = await scriptedCursor({ signedIn: true });
  t.after(() => cur.close());
  seed(cur, (id, options) => cur.seed(id, options));
  await cur.start();
  cur.script("First task", { steps: [{ type: "text-delta", text: "Working" }, { until: "cursor-turn-ended" }, { type: "text-delta", text: "Done." }] });
  cur.script("Before it", { steps: [{ type: "text-delta", text: "Heard before." }] });
  cur.script(EDITED, { steps: [{ type: "text-delta", text: "Heard the edit." }] });
  await cur.prompt(target, "First task");
  const heard = text => cur.sent().filter(entry => entry.text.includes(text)).length;
  await editsInPlace(cur, { heard, end: () => cur.go("cursor-turn-ended") });
});
