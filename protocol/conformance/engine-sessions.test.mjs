// Session and message behavior through the selected resident and its engine API.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { DatabaseSync } from "node:sqlite";
import { assertPrompts, firstTold, isolatedEnv, openLine, readJSON, request, until, withoutPersonLine, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { allowFixtureGit, git } from "./engine.mjs";
import { hasWakes, setWakes, wakesOf } from "./wakes.mjs";

const vectors = JSON.parse(fs.readFileSync(new URL("../vectors/message-parts.json", import.meta.url)));

test("messages saved before parts were kept still show their parts", { timeout: 45000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("message-parts");
  const resident = await here.start().ready();
  const response = await request(resident, "POST", "kuvo/messages/parts", {
    texts: vectors.read.map(row => row.text),
  });
  assert.equal(response.status, 200);
  for (const [index, row] of vectors.read.entries()) {
    assert.deepEqual(response.json.parts[index], row.parts, row.about);
  }
  const windowsPaths = ["C:\\work\\draft.txt", "\\\\share\\folder\\paper.pdf"];
  const windowsNote = ["Keep the attachments.", "", "<attached-files>",
    "Open these attached files with your tools if you need them:", ...windowsPaths,
    "C:relative.txt", "</attached-files>"].join("\n");
  const windows = await request(resident, "POST", "kuvo/messages/parts", { texts: [windowsNote] });
  assert.equal(windows.status, 200, windows.text);
  assert.deepEqual(windows.json.parts, [{ words: "Keep the attachments.", paths: windowsPaths }]);
  for (const texts of [[1], Array(501).fill("a")]) {
    const invalid = await request(resident, "POST", "kuvo/messages/parts", { texts });
    assert.equal(invalid.status, 400, invalid.text);
  }
});

/** A computer whose conversations, `ids` (or `[id, options]`), are its Antigravity's (`acp.mjs`). */
async function onAgents(t, name, ids = [], { start = true } = {}) {
  const { computer } = await bench(t, { agents: true });
  const here = await computer(name);
  for (const each of ids) {
    const [id, options] = Array.isArray(each) ? each : [each, {}];
    here.agents.seed(id, { directory: here.home, ...options });
  }
  const record = start ? await here.start().ready() : undefined;
  return { here, record };
}
const desktop = { "x-kuvo-from": "app" };
const said = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
/** A conversation's queue as the app follows it: its first frame on the line. */
async function queueItems(record, id) {
  const watch = Buffer.from(JSON.stringify({ q: `kuvo/sessions/${id}/queue/events` })).toString("base64url");
  const line = await openLine(record, "?watch=" + watch, undefined, desktop);
  try {
    for await (const frame of line.frames()) if (frame.t === "q") return frame.d.items;
  } finally {
    line.close();
  }
}
/** A conversation's rows ending in a finished turn at `at`. */
const finished = at => [{ type: "user", text: "Earlier.", time: { created: at } }, { type: "idle", outcome: "succeeded", time: { created: at } }];
/** Its rows from the user, once there are `count`. */
async function userRows(here, record, id, count) {
  let rows = [];
  await until(async () => (rows = (await here.agents.rows(record, id)).filter(row => row.type === "user")).length >= count,
    () => `Only ${rows.length} of its messages arrived: ${JSON.stringify(rows).slice(-800)}`, 20000, 50);
  return rows;
}

test("send distinguishes your text from a replay", { timeout: 45000 }, async t => {
  const target = "ses_send";
  const { here, record } = await onAgents(t, "engine-send-envelope", [target]);
  const send = body => request(record, "POST", "kuvo/sessions/" + target + "/send", body, desktop);
  for (const fields of [{ words: "  " }, { text: " " }]) assert.equal((await send(fields)).status, 400);
  const absent = await request(record, "POST", "kuvo/sessions/ses_missing/send", { words: "Here" }, desktop);
  assert.equal(absent.status, 404, absent.text);
  const unlisted = await send({ id: "msg_unknown", words: "Ask @Nova", named: ["ses_nova"] });
  assert.equal(unlisted.status, 409, unlisted.text);
  assert.match(unlisted.json.message, /isn’t known|isn't known/);
  assert.deepEqual(here.agents.prompts(), []);

  const body = { id: "msg_command", words: "/review-quick main", keyword: "/plan", command: "review-quick" };
  assert.equal((await send(body)).status, 200);
  assert.equal((await send(body)).status, 200);
  const [command] = await userRows(here, record, target, 1);
  assert.deepEqual([command.id, command.text, command.metadata.kuvo.parts], [body.id, body.words, { words: body.words }]);

  const letter = "[Message from Ada · ses_ada] (To answer, use send_message to ses_ada.)\n\nAsk again";
  assert.equal((await send({ id: "msg_asWritten", words: letter })).status, 200);
  assert.deepEqual((await userRows(here, record, target, 2))[1].metadata.kuvo.parts, { words: letter });
  const replay = await send({ id: "msg_replay", text: letter, files: [{ uri: "data:image/png;base64,cG5n", name: "a.png" }] });
  assert.equal(replay.status, 200, replay.text);
  const written = (await userRows(here, record, target, 3))[2];
  assert.ok(written.text.startsWith(letter + "\n\n<attached-files>\n"), written.text);
  const { parts } = written.metadata.kuvo;
  assert.deepEqual(parts.mail, { name: "Ada", session: "ses_ada" });
  assert.ok(parts.words.startsWith("Ask again\n\n<attached-files>"), parts.words);
  const saved = written.text.split("\n").find(line => line.endsWith(path.sep + "a.png"));
  assert.equal(fs.readFileSync(saved, "utf8"), "png");
  await until(() => here.agents.prompts().length === 3, "Its messages never all reached the agent.", 20000);
  assertPrompts(here.agents.prompts().map((text, index) => index ? text.split("\n")[0] : text), [body.words, letter.split("\n")[0], letter.split("\n")[0]]);
});

test("a message's pasted parts are kept with it, of the words it keeps", {
  timeout: 45000,
}, async t => {
  const target = "ses_pasted";
  const { here, record } = await onAgents(t, "engine-pasted", [target]);
  const send = body => request(record, "POST", "kuvo/sessions/" + target + "/send", body, desktop);
  const log = Array.from({ length: 20 }, (_, n) => `2026-11-30 03:0${n % 10}:00 Wake Requests [process=mDNSResponder]`).join("\n");
  const words = `  Here's the log:\n\n${log}\n`;
  const start = Buffer.byteLength(words.slice(0, words.indexOf("2026")));
  // (One inside the first, one reaching past the words: left out.)
  const pasted = [{ start, end: start + Buffer.byteLength(log) }, { start: 3, end: 5 }, { start: 0, end: 100000 }];
  assert.equal((await send({ id: "msg_pasted", words, pasted })).status, 200);
  assert.equal((await send({ id: "msg_pastedWidget", words, pasted: pasted.slice(0, 1), widget: "Logs" })).status, 200);
  const rows = await userRows(here, record, target, 2);
  // Of the words kept: trimmed, so two bytes earlier.
  const kept = [{ start: start - 2, end: start - 2 + Buffer.byteLength(log) }];
  assert.deepEqual(rows[0].metadata.kuvo.parts, { words: words.trim(), pasted: kept });
  assert.deepEqual(rows[1].metadata.kuvo.parts, { words: words.trim(), widget: "Logs", pasted: kept });
});

test("queue add preserves fields, replays, and saved parts", { timeout: 45000 }, async t => {
  const target = "ses_queue";
  const { here, record } = await onAgents(t, "engine-queue-envelope", [target]);
  const add = body => request(record, "POST", "kuvo/sessions/" + target + "/queue/add", body, desktop);
  const draft = { id: "msg_fresh", words: "After this", widget: "Plans", delivery: "queue" };
  const fresh = await add(draft);
  assert.equal(fresh.status, 200, fresh.text);
  assert.equal(fresh.json.waits, false);
  const [first] = await userRows(here, record, target, 1);
  assert.equal(first.text, "After this\n\n<from-widget>\nThe user sent this from a widget shown in this conversation (show_widget), titled:\nPlans\n</from-widget>");
  assert.deepEqual(first.metadata.kuvo.parts, { words: "After this", widget: "Plans" });
  const retry = await add(draft);
  assert.equal(retry.status, 200, retry.text);
  assert.equal(retry.json.waits, false);

  const letter = "[Message from Ada · ses_ada] (To answer, use send_message to ses_ada.)\n\nThe build is green.";
  const again = await add({ id: "msg_letter", text: letter, again: true, words: "The build is green.", delivery: "queue" });
  assert.equal(again.status, 200, again.text);
  const parts = { words: "Check CI", widget: "Build" };
  const kept = await add({ id: "msg_kept", text: "Check CI", words: "Check CI", kept: true, metadata: { kuvo: { parts } } });
  assert.equal(kept.status, 200, kept.text);
  const rows = await userRows(here, record, target, 3);
  assert.deepEqual(rows.map(row => row.id), [draft.id, "msg_letter", "msg_kept"]);
  assert.equal(rows[1].text, letter);
  assert.deepEqual(rows[1].metadata.kuvo.parts, { words: "The build is green.", mail: { name: "Ada", session: "ses_ada" } });
  assert.deepEqual(rows[2].metadata.kuvo.parts, parts);
});

test("queue Add says when there's no such conversation", { timeout: 45000 }, async t => {
  const { here, record } = await onAgents(t, "queue-missing");
  const added = await request(record, "POST", "kuvo/sessions/ses_missing/queue/add", { id: "msg_nowhere", text: "Check the notes." }, desktop);
  assert.equal(added.status, 404, added.text);
  assert.deepEqual(here.agents.prompts(), []);
});

test("a stopped queue refuses Add when the payload cannot be saved and accepts a clean retry", { timeout: 45000 }, async t => {
  const session = "ses_saveQueue";
  const { here, record: resident } = await onAgents(t, "queue-save-failure", [session]);
  const id = "msg_saveQueue";
  const route = `kuvo/sessions/${session}`;
  const queue = route + "/queue";
  assert.equal((await request(resident, "POST", route + "/stop", undefined, desktop)).status, 200);
  const file = path.join(here.home, "run", "waiting", id + ".json");
  fs.mkdirSync(file, { recursive: true });
  const add = () => request(resident, "POST", queue + "/add", { id, words: "Save it." }, desktop);
  const failed = await add();
  assert.equal(failed.status, 500, failed.text);
  assert.match(failed.json.message, /couldn.t save the message/);
  const saved = path.join(here.home, "run", "queues.json");
  assert.deepEqual(readJSON(saved)[session].waiting ?? [], []);
  fs.rmdirSync(file);
  if (process.platform !== "win32" && process.getuid?.() !== 0) {
    const run = path.dirname(saved);
    const before = fs.statSync(run).mode & 0o777;
    fs.chmodSync(run, 0o500);
    try {
      const refused = await add();
      assert.equal(refused.status, 500, refused.text);
      assert.deepEqual(readJSON(saved)[session].waiting ?? [], []);
      if (fs.existsSync(file)) assert.match(readJSON(file).text, /Save it/);
    } finally {
      fs.chmodSync(run, before);
    }
  }
  const retried = await add();
  assert.equal(retried.status, 200, retried.text);
  assert.equal(retried.json.waits, true);
  assert.deepEqual(readJSON(saved)[session].waiting.map(row => row.id), [id]);
  assert.equal(readJSON(file).text, "Save it.");
  assert.deepEqual(here.agents.prompts(), []);
});

test("rename and archive keep session notes, and a subagent goes with its conversation", { timeout: 45000 }, async t => {
  const notes = { kuvo: { startedBy: "ses_starter", archived: true }, another: { kept: true } };
  const { here, record: resident } = await onAgents(t, "engine-actions", [
    ["ses_project", { title: "Before", metadata: notes }],
    ["ses_child", { title: "Child", parent: "ses_project" }],
    ["ses_seat", { title: "Seat", metadata: { kuvo: { seat: "grp_test" } } }],
    ["ses_hidden", { title: "Internal", metadata: { kuvo: { engineFor: "ses_project" } } }],
  ]);
  const route = "kuvo/sessions/ses_project";
  const call = (method, at, body) => request(resident, method, at, body, desktop);
  assert.equal((await call("GET", "kuvo/sessions/ses%E0/actions")).status, 403);
  const rename = await call("POST", route + "/rename", { title: "  After  " });
  assert.equal(rename.status, 200, rename.text);
  assert.equal(rename.json.info.title, "After");
  assert.deepEqual(rename.json.info.metadata, notes);
  assert.equal((await call("POST", route + "/rename", { title: "  " })).status, 400);

  for (const pinned of [true, false]) {
    const changed = await call("POST", route + "/pin", { pinned });
    assert.equal(changed.status, 200, changed.text);
    assert.deepEqual(changed.json.info.metadata, { ...notes, "kuvo.pinned": pinned });
  }

  const stale = await call("POST", route + "/archive", { archived: false, was: { updated: 0, archived: true } });
  assert.equal(stale.status, 409);
  assert.equal(stale.json.message, "It changed since you read it.");
  const updated = (await call("GET", "kuvo/agents/api/session/ses_project")).json.data.time.updated;
  const unarchive = await call("POST", route + "/archive", { archived: false, was: { updated, archived: true } });
  assert.equal(unarchive.status, 200, unarchive.text);
  assert.deepEqual(unarchive.json.info.metadata, {
    kuvo: { startedBy: "ses_starter" }, another: { kept: true }, "kuvo.archived": false, "kuvo.pinned": false,
  });
  const child = await call("DELETE", "kuvo/sessions/ses_child");
  assert.equal(child.status, 409);
  assert.match(child.json.message, /subagent/);
  for (const [id, message] of [["ses_seat", /seat/], ["ses_hidden", /another conversation/]]) {
    const refused = await call("DELETE", "kuvo/sessions/" + id);
    assert.equal(refused.status, 409, refused.text);
    assert.match(refused.json.message, message);
  }
  assert.equal((await call("POST", route + "/stop", {})).status, 200);
  const queued = { id: "msg_deletedWithSession", words: "Saved for later", delivery: "queue" };
  const kept = await call("POST", route + "/send", queued);
  assert.deepEqual(kept.json, { waits: true });
  const waiting = path.join(here.home, "run/waiting", queued.id + ".json");
  assert.equal(fs.existsSync(waiting), true);
  const deleted = await call("DELETE", route);
  assert.equal(deleted.status, 200, deleted.text);
  assert.deepEqual(deleted.json, { session: "ses_project" });
  assert.deepEqual((await call("DELETE", route)).json, deleted.json);
  assert.equal((await call("DELETE", route, { was: { archived: false, updated: 1 } })).status, 409);
  assert.equal((await call("GET", "kuvo/agents/api/session/ses_project")).status, 404);
  await until(() => !fs.existsSync(waiting), "The deleted session's waiting payload was retained.");
  assert.deepEqual(here.agents.prompts(), []);
});

test("writing in an archived conversation brings it back, whoever archived it, and an agent's message doesn't", { timeout: 60000 }, async t => {
  const archived = { "kuvo.archived": true };
  const { here, record } = await onAgents(t, "archive-written-in", [
    ["ses_byHand", { title: "By hand", metadata: archived }],
    ["ses_byKuvo", { title: "By Kuvo", metadata: { ...archived, kuvo: { autoArchive: { activity: 1, pull: null } } } }],
    ["ses_edited", { title: "Edited", metadata: archived, messages: [{ id: "msg_first", type: "user", text: "Say it." }] }],
    ["ses_toldByAgent", { title: "Told", metadata: archived }],
  ]);
  // (Its wake-ups are held while it's archived.)
  await until(() => hasWakes(here.home), "It never got to its wake-ups.");
  setWakes(here.home, "ses_byHand", { hold: "archived" });
  const list = async () => (await request(record, "GET", "kuvo/sessions/list", undefined, desktop)).json;
  const isArchived = async id => (await list()).sessions[id]?.archived === true;
  const grouped = async () => (await list()).archivedGroups.flatMap(group => group.sessions).sort();
  await until(async () => (await grouped()).length === 4, "The archived conversations were never listed.");

  for (const id of ["ses_byHand", "ses_byKuvo"]) {
    const sent = await request(record, "POST", `kuvo/sessions/${id}/send`, { id: `msg_to${id.slice(4)}`, words: "Go on with this", delivery: "steer" }, desktop);
    assert.equal(sent.status, 200, sent.text);
    await until(async () => !await isArchived(id), `${id} stayed archived after a message.`);
  }
  assert.equal(wakesOf(here.home, "ses_byHand").hold, null, "its wake-ups run again");
  const edited = await request(record, "POST", "kuvo/agents/api/session/ses_edited/edit-resend", { messageID: "msg_first", id: "msg_again", text: "Say it again." }, desktop);
  assert.equal(edited.status, 200, edited.text);
  await until(async () => !await isArchived("ses_edited"), "An edited message left it archived.");

  const told = { id: "msg_fromAgent", words: "For your notes", delivery: "steer" };
  assert.equal((await request(record, "POST", "kuvo/sessions/ses_toldByAgent/send", told)).status, 200);
  // Archived again, the same message asked again only gets its answer.
  await request(record, "POST", "kuvo/sessions/ses_byHand/archive", { archived: true }, desktop);
  const again = await request(record, "POST", "kuvo/sessions/ses_byHand/send", { id: "msg_tobyHand", words: "Go on with this", delivery: "steer" }, desktop);
  assert.equal(again.status, 200, again.text);
  await until(async () => (await grouped()).join() === "ses_byHand,ses_toldByAgent", async () => `Archived now: ${await grouped()}`);
});

test("concurrent session note writes keep each other's notes", { timeout: 45000 }, async t => {
  const id = "ses_notes";
  const initial = { pinned: "another owner’s note", kuvo: { approval: "auto", startedBy: "ses_first" } };
  const { record: resident } = await onAgents(t, "session-note-turns", [[id, { metadata: initial }], "ses_otherNotes"]);
  const edit = (id, field, value) => request(resident, "POST",
    `kuvo/sessions/${id}/${field === "pinned" ? "pin" : "archive"}`, { [field]: value }, desktop);
  const notes = async () => (await request(resident, "GET", `kuvo/agents/api/session/${id}`, undefined, desktop)).json.data.metadata;
  const both = await Promise.all([edit(id, "pinned", true), edit(id, "archived", true), edit("ses_otherNotes", "pinned", true)]);
  assert.deepEqual(both.map(answer => answer.status), [200, 200, 200]);
  assert.deepEqual(await notes(), { ...initial, "kuvo.archived": true, "kuvo.pinned": true });
  const changed = await Promise.all([edit(id, "pinned", false), edit(id, "archived", false)]);
  assert.deepEqual(changed.map(answer => answer.status), [200, 200]);
  assert.deepEqual(await notes(), { ...initial, "kuvo.archived": false, "kuvo.pinned": false });
  assert.equal((await edit("ses_absent", "pinned", true)).status, 404);
});

test("session note writers wait on a conversation's lock, not the retired writer's, and remove only stale locks", { timeout: 45000 }, async t => {
  const session = "ses_noteLock";
  const other = "ses_otherNoteLock";
  const { here } = await onAgents(t, "compatible-session-note-locks", [session, other], { start: false });
  const notes = path.join(here.home, "run", "notes");
  const lock = id => path.join(notes, createHash("sha256").update(id).digest("hex").slice(0, 32) + ".lock");
  const live = lock(session);
  const stale = lock("ses_staleLock");
  const old = path.join(here.home, "run", "work", ".notes.lock");
  for (const file of [live, stale]) fs.mkdirSync(file, { recursive: true });
  const then = new Date(Date.now() - 90000);
  fs.utimesSync(stale, then, then);
  const record = await here.start().ready();
  await until(() => !fs.existsSync(stale), "the startup check to clear abandoned session locks", 4000);
  assert.equal(fs.existsSync(live), true);
  const rename = (id, title) => request(record, "POST", `kuvo/sessions/${id}/rename`, { title }, desktop);
  const title = async () => (await request(record, "GET", `kuvo/agents/api/session/${session}`, undefined, desktop)).json.data.title;
  const first = rename(session, "After the other writer");
  first.catch(() => {});
  try {
    assert.equal((await rename(other, "Independent writer")).status, 200);
    await new Promise(resolve => setTimeout(resolve, 150));
    assert.equal(await title(), "ACP fixture");
  } finally {
    fs.rmdirSync(live);
  }
  assert.equal((await first).status, 200);
  // A lock the retired TypeScript writer left (`run/work/.notes.lock`) holds nothing up, and stays
  // where it is (54806ba86, #5193).
  fs.mkdirSync(old, { recursive: true });
  try {
    assert.equal((await rename(session, "After the older writer")).status, 200);
    assert.equal(await title(), "After the older writer");
    assert.equal(fs.existsSync(old), true);
  } finally {
    fs.rmdirSync(old);
  }
  assert.equal(fs.existsSync(live), false);
});

test("deleted conversations let go of attachments unless a branch still shows them", { timeout: 45000 }, async t => {
  const original = "ses_attachmentOwner", branch = "ses_attachmentBranch", other = "ses_attachmentOther";
  const { here } = await onAgents(t, "attachment-retention", [original, other], { start: false });
  const stored = id => path.join(here.home, "attachments", id, "copy", "notes.txt");
  for (const id of [original, branch, other, "ses_alreadyDeleted", "ses_recentlyMoved"]) write(stored(id), "stored");
  write(path.join(here.home, "run", "moves", "moved.json"), JSON.stringify([
    { session: "ses_recentlyMoved", key: "other", at: Date.now() },
  ]));
  here.agents.seed(branch, {
    directory: here.home,
    metadata: { kuvo: { branchedFrom: original } },
    messages: [{ type: "user", text: stored(original) }],
  });
  const record = await here.start().ready();
  const remove = async id => {
    const reply = await request(record, "DELETE", "kuvo/sessions/" + id, undefined, desktop);
    assert.equal(reply.status, 200, reply.text);
  };
  await remove(other);
  assert.equal(fs.existsSync(stored(other)), false, "a deleted conversation's files go with it");
  assert.equal(fs.existsSync(stored("ses_alreadyDeleted")), false, "files left before the resident started are swept");
  assert.equal(fs.readFileSync(stored("ses_recentlyMoved"), "utf8"), "stored", "a move still protects attachments");
  await remove(original);
  assert.equal(fs.readFileSync(stored(original), "utf8"), "stored", "a branch still shows the original's file");
  await remove(branch);
  assert.equal(fs.existsSync(stored(branch)), false);
  assert.equal(fs.existsSync(stored(original)), false, "the original's files go when its last reference is deleted");
});

test("OpenCode's older parts and the saved copy both keep attachments visible", { timeout: 45000 }, async t => {
  const branch = "ses_overlap", deleted = "ses_deleteTrigger", previous = "ses_previous";
  const { here } = await onAgents(t, "attachment-retention-opencode", [branch, deleted], { start: false });
  const original = path.join(here.home, "attachments", previous, "notes.txt");
  const removed = path.join(here.home, "attachments", deleted, "notes.txt");
  write(original, "retained in old part");
  write(removed, "no longer shown");
  const dbPath = path.join(here.home, "data", "opencode", "opencode.db");
  fs.mkdirSync(path.dirname(dbPath), { recursive: true });
  const db = new DatabaseSync(dbPath);
  db.exec("CREATE TABLE session_v2(id TEXT PRIMARY KEY, parent_id TEXT, project_id TEXT, directory TEXT, title TEXT, " +
    "metadata TEXT, permission TEXT, agent TEXT, model TEXT, cost REAL, tokens_input INTEGER, tokens_output INTEGER, " +
    "tokens_reasoning INTEGER, tokens_cache_read INTEGER, tokens_cache_write INTEGER, idle_outcome TEXT, " +
    "time_created INTEGER, time_updated INTEGER, time_busy INTEGER, time_idle INTEGER, time_viewed INTEGER, " +
    "time_compacting INTEGER, time_archived INTEGER); " +
    "CREATE TABLE session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, data TEXT); " +
    "CREATE TABLE session_part(message_id TEXT, session_id TEXT, data TEXT)");
  db.prepare("INSERT INTO session_v2(id, metadata) VALUES (?, ?)").run(branch, JSON.stringify({ kuvo: { branchedFrom: previous } }));
  db.prepare("INSERT INTO session_message VALUES (?, ?, ?, ?, ?)").run("msg_older", branch, "user", 1, "{}");
  db.prepare("INSERT INTO session_part VALUES (?, ?, ?)").run("msg_older", branch, JSON.stringify({ type: "text", text: original }));
  db.close();
  const record = await here.start().ready();
  const reply = await request(record, "DELETE", "kuvo/sessions/" + deleted, undefined, desktop);
  assert.equal(reply.status, 200, reply.text);
  assert.equal(fs.readFileSync(original, "utf8"), "retained in old part");
  assert.equal(fs.existsSync(removed), false);
});

test("unreadable conversation data keeps attachments until it can be accounted for", { timeout: 45000 }, async t => {
  const owner = "ses_unreadableOwner", heldOwner = "ses_unreadableHeldOwner";
  const { here } = await onAgents(t, "attachment-retention-unreadable", [owner, heldOwner], { start: false });
  const unknown = path.join(here.home, "attachments", "ses_maybeReferenced", "notes.txt");
  const own = path.join(here.home, "attachments", owner, "notes.txt");
  const held = path.join(here.home, "attachments", heldOwner, "notes.txt");
  const corrupt = path.join(here.home, "agents", "sessions", "ses_unreadable", "session.json");
  write(corrupt, "not valid JSON");
  write(unknown, "still needed");
  write(own, "stored");
  write(held, "held");
  const record = await here.start().ready();
  const removed = await request(record, "DELETE", "kuvo/sessions/" + owner, undefined, desktop);
  assert.equal(removed.status, 200, removed.text);
  assert.equal(fs.readFileSync(unknown, "utf8"), "still needed");
  assert.equal(fs.readFileSync(own, "utf8"), "stored");
  assert.equal(fs.readFileSync(corrupt, "utf8"), "not valid JSON");
  fs.rmSync(path.dirname(corrupt), { recursive: true });
  const holder = path.join(here.home, "run", "agents", "hold", "0123456789ab.json");
  write(holder, "unreadable holder");
  try {
    const removedHeld = await request(record, "DELETE", "kuvo/sessions/" + heldOwner, undefined, desktop);
    assert.equal(removedHeld.status, 200, removedHeld.text);
    assert.equal(fs.readFileSync(held, "utf8"), "held");
    assert.equal(fs.readFileSync(holder, "utf8"), "unreadable holder");
  } finally {
    // The bench's shutdown reads holder records to stop the actual test processes.
    // This fixture deliberately isn't one, so take it away after the assertions.
    fs.rmSync(holder, { force: true });
  }
});

test("Delete with an earlier revision refuses a session changed since", { timeout: 45000 }, async t => {
  const session = "ses_delete";
  const { record } = await onAgents(t, "engine-delete-revision", [[session, { title: "A saved conversation", metadata: { "kuvo.archived": true } }]]);
  const route = "kuvo/sessions/" + session;
  const actions = await request(record, "GET", route + "/actions", undefined, desktop);
  assert.equal(actions.status, 200, actions.text);
  const confirm = actions.json.actions.find(row => row.id === "delete").confirm;
  const remove = was => request(record, "DELETE", route, was === undefined ? undefined : { was }, desktop);
  for (const was of [{ updated: 1, archived: false, confirm }, { updated: 0, archived: true, confirm }]) {
    const stale = await remove(was);
    assert.equal(stale.status, 409, stale.text);
    assert.equal(stale.json.message, "It changed since you read it.");
  }
  assert.equal((await remove({ updated: 1, archived: true, confirm })).status, 200);
  assert.equal((await request(record, "GET", "kuvo/agents/api/session/" + session, undefined, desktop)).status, 404);
});

test("a busy conversation can steer, edit and remove messages in its queue", { timeout: 45000 }, async t => {
  const session = "ses_queue";
  const { here, record: resident } = await onAgents(t, "engine-queue", [[session, { title: "Busy" }]]);
  here.agents.script("Keep busy", here.agents.waitsOnHelper("never"));
  const at = "kuvo/sessions/" + session;
  const send = (id, words, delivery = "queue") => request(resident, "POST", at + "/send", { id, words, delivery }, desktop);
  assert.equal((await send("msg_busy", "Keep busy", "steer")).status, 200);
  await until(() => here.agents.prompts().length === 1, "Its turn never started.", 20000);
  here.agents.takesSteers("Keep busy");
  assert.equal((await send("msg_first", "first")).status, 200);
  assert.equal((await send("msg_edit", "edit me")).status, 200);
  assert.equal((await send("msg_drop", "take back")).status, 200);
  const line = () => queueItems(resident, session);

  const steer = await request(resident, "POST", at + "/queue/msg_first/steer", undefined, desktop);
  assert.equal(steer.status, 200, steer.text);
  assert.deepEqual(here.agents.sent("session/cancel"), []);
  // The running agent takes a message to steer into its turn, so it leaves the queue at once.
  await until(() => here.agents.prompts().at(-1).includes("first"),
    () => "The steered message never reached the running turn: " + JSON.stringify(here.agents.heard().slice(-8)), 20000);
  await until(async () => {
    const rows = await line();
    return rows?.every(row => row.id !== "msg_first") && rows;
  }, "the steered message to leave its queue");
  assert.deepEqual((await line()).map(row => [row.id, row.delivery]),
    [["msg_edit", "queue"], ["msg_drop", "queue"]]);
  const removed = await request(resident, "DELETE", at + "/queue/msg_edit?receipt=msg_undo", undefined, desktop);
  assert.equal(removed.status, 200, removed.text);
  assert.equal(removed.json.removed.words, "edit me");
  assert.equal(removed.json.removed.delivery, "queue");
  assert.equal(removed.json.removed.id, "msg_edit");
  assert.equal(removed.json.removed.before, "msg_drop");
  assert.equal(removed.json.removed.receipt, "msg_undo");
  assert.equal((await request(resident, "DELETE", at + "/queue/msg_drop", undefined, desktop)).status, 200);
  assert.equal((await request(resident, "DELETE", at + "/queue/msg_missing", undefined, desktop)).status, 404);
  assert.equal((await send("msg_changed", "edited words")).status, 200);
  assert.deepEqual((await line()).map(row => [row.id, row.words]), [["msg_changed", "edited words"]]);
});

/** A conversation on its Antigravity, at work on a turn that doesn't end by itself; with
 * `takesSteers`, one that takes a message meanwhile. */
async function busyOnAgents(t, name, id, options, { takesSteers = false } = {}) {
  const { here } = await onAgents(t, name, [[id, options ?? {}]], { start: false });
  const box = here.start();
  const record = await box.ready();
  here.agents.script("Keep busy", takesSteers ? here.agents.waitsOnHelper("never") : [said("Working"), "hang"]);
  const sent = await request(record, "POST", `kuvo/sessions/${id}/send`, { id: "msg_keepBusy", words: "Keep busy", delivery: "steer" }, desktop);
  assert.equal(sent.status, 200, sent.text);
  await until(() => here.agents.prompts().length === 1, "Its turn never started.", 20000);
  if (takesSteers) here.agents.takesSteers("Keep busy");
  return { here, record, box };
}

test("a stopped queue shows messages in order and Edit returns carried and retained files", { timeout: 45000 }, async t => {
  const session = "ses_editFiles";
  const { record: resident } = await busyOnAgents(t, "queue-edit-files", session);
  const id = "msg_editFiles";
  const route = `kuvo/sessions/${session}`;
  const queue = route + "/queue";
  const words = "Look at both attachments.";
  const picture = { name: "shot.png", uri: "data:image/png;base64,YQ==" };
  const zip = { name: "logs.zip", uri: "data:application/zip;base64,UEsDBA==" };
  const attached = { name: "held.png", uri: "data:image/png;base64,Yg==" };
  const call = (method, at, body) => request(resident, method, at, body, desktop);
  // What waits in its line: a message with a file, and a letter.
  assert.equal((await call("POST", route + "/send", { id: "msg_heldFile", words: "First.", files: [attached], delivery: "queue" })).status, 200);
  const letter = "[Message from Mira · ses_mira] (To answer, use send_message to ses_mira.)\n\nCheck this.";
  assert.equal((await call("POST", route + "/send", { id: "msg_mail", text: letter, delivery: "queue" })).status, 200);
  assert.equal((await call("POST", queue + "/hold")).json.paused, true);
  for (const invalid of [route + "/send", queue + "/add"]) {
    const refusal = await call("POST", invalid, { id: "msg_bad_id", text: "Keep it.", kept: true, delivery: "queue" });
    assert.equal(refusal.status, 400, refusal.text);
    assert.match(refusal.json.message, /Send it again as a new message/);
  }
  const send = await call("POST", queue + "/add", { id, words, files: [picture, zip] });
  assert.equal(send.status, 200, send.text);
  assert.equal(send.json.waits, true);
  const found = await until(async () => {
    const response = await call("GET", queue + "?items=1");
    const items = await queueItems(resident, session);
    return items?.length === 3 && { ...response.json, items };
  }, "the queue to show the two waiting messages and the saved message");
  assert.deepEqual(found.held, []);
  assert.deepEqual(found.items.map(item => [item.id, item.words, item.files, item.from, item.held]), [
    ["msg_heldFile", "First.", [attached.name], null, false],
    ["msg_mail", "Check this.", [], "Mira", false],
    [id, words, [picture.name], null, false],
  ]);
  assert.equal(found.items[2].on, "box");
  const editHeld = await call("DELETE", queue + "/msg_heldFile?receipt=msg_editHeld");
  assert.equal(editHeld.status, 200, editHeld.text);
  assert.deepEqual(editHeld.json.removed.attached.map(file => file.name), [attached.name]);
  assert.equal(editHeld.json.removed.before, "msg_mail");
  assert.deepEqual(editHeld.json.held, []);
  const edit = await call("DELETE", queue + "/" + id + "?receipt=msg_editBoth");
  assert.equal(edit.status, 200, edit.text);
  assert.equal(edit.json.removed.draft, words);
  assert.deepEqual(edit.json.removed.files, [picture]);
  assert.deepEqual(edit.json.removed.attached.map(file => file.name), ["shot.png", "logs.zip"]);
  assert.equal(edit.json.removed.attached[0].uri, picture.uri);
  assert.deepEqual(fs.readFileSync(new URL(edit.json.removed.attached[1].uri)), Buffer.from("PK\x03\x04"));
  for (const [item, receipt] of [["msg_heldFile", "msg_editHeld"], [id, "msg_editBoth"]]) {
    assert.equal((await call("POST", queue + "/" + item + "/ack", { receipt })).status, 200);
    assert.equal((await call("DELETE", queue + "/" + item + "?receipt=" + receipt)).status, 404);
  }
});

// (Queue rows once named their files only: clients drew pills for their pictures, #5155.)
test("queue rows give the address of each file kept on the computer, so a picture shows as one", { timeout: 45000 }, async t => {
  const session = "ses_rowFiles";
  const { here, record: resident } = await busyOnAgents(t, "queue-row-files", session);
  const route = `kuvo/sessions/${session}`;
  const call = (method, at, body) => request(resident, method, at, body, desktop);
  // Pictures pasted on this computer go by their address; one sent with its bytes doesn't.
  const kept = name => {
    const at = path.join(here.home, name);
    fs.writeFileSync(at, Buffer.from("\x89PNG\r\n\x1a\n"));
    return { name, uri: new URL("file://" + at).href };
  };
  const steered = kept("Pasted Image 1.png");
  const waiting = kept("Pasted Image 2.png");
  const inline = { name: "inline.png", uri: "data:image/png;base64,YQ==" };
  // One waiting in its line; then, while paused, one waiting on the box.
  assert.equal((await call("POST", route + "/send", { id: "msg_rowSteer", words: "Look [Image 1]", files: [steered], delivery: "queue" })).status, 200);
  assert.equal((await call("POST", route + "/queue/hold")).json.paused, true);
  const added = await call("POST", route + "/queue/add", { id: "msg_rowWaits", words: "And [Image 1]", files: [waiting, inline] });
  assert.equal(added.status, 200, added.text);
  const items = await until(async () => {
    const items = await queueItems(resident, session);
    return items?.length === 2 && items;
  }, "the queue to show both messages");
  const row = id => items.find(item => item.id === id);
  assert.deepEqual(row("msg_rowSteer").attached, [steered]);
  assert.deepEqual(row("msg_rowWaits").attached, [waiting], "only those kept on the computer: an inline one would put its bytes in every listing");
  assert.deepEqual(row("msg_rowWaits").files, [waiting.name, inline.name]);
});

test("wake-up rows show the same saved summary in the agent's line or the resident queue", { timeout: 45000 }, async t => {
  const session = "ses_wakeSummary";
  const { record } = await busyOnAgents(t, "queue-wake-summary", session);
  const words = "Check everything. More instructions here.";
  const text = "[Wake-up] " + words;
  const summary = "Check the release";
  const metadata = { kuvo: { wake: { summary } } };
  const route = `kuvo/sessions/${session}/queue`;
  const call = (method, at, body) => request(record, method, at, body, desktop);
  const line = await call("POST", route + "/add", { id: "msg_lineWake", text, metadata, words, from: "Wake-up", kept: true, delivery: "queue" });
  assert.equal(line.json.waits, false, line.text);
  assert.equal((await call("POST", route + "/hold")).json.paused, true);
  const add = await call("POST", route + "/add", { id: "msg_boxWake", text, metadata, words, from: "Wake-up", kept: true });
  assert.equal(add.json.waits, true);
  const items = await until(async () => {
    const items = await queueItems(record, session);
    return items?.length === 2 && items;
  }, "both wake-up rows to be listed");
  assert.deepEqual(items.map(row => [row.id, row.from, row.words]), [["msg_lineWake", "Wake-up", summary], ["msg_boxWake", "Wake-up", summary]]);
  assert.equal(items[1].on, "box");
  const taken = await call("DELETE", route + "/msg_boxWake");
  assert.equal(taken.json.removed.text, text);
});

test("Edit says a message already delivered isn't waiting", { timeout: 45000 }, async t => {
  const session = "ses_editRefused";
  const { here, record: resident } = await busyOnAgents(t, "queue-edit-refused", session);
  const queue = `kuvo/sessions/${session}/queue`;
  const gone = await request(resident, "DELETE", queue + "/msg_keepBusy", undefined, desktop);
  assert.equal(gone.status, 404, gone.text);
  assert.equal(gone.json.removed, undefined);
  assert.deepEqual(await here.agents.users(resident, session), ["msg_keepBusy"]);
});

test("Send Now on a stopped queue hands its agent the saved message and retires its waiting copy", { timeout: 45000 }, async t => {
  const session = "ses_unconfirmed";
  const id = "msg_unconfirmed";
  const { here, record: resident } = await onAgents(t, "queue-unconfirmed", [session]);
  const queue = `kuvo/sessions/${session}/queue`;
  assert.equal((await request(resident, "POST", `kuvo/sessions/${session}/stop`, undefined, desktop)).status, 200);
  assert.equal((await request(resident, "POST", queue + "/add", { id, words: "Wait for proof.", delivery: "queue" }, desktop)).json.waits, true);
  const file = path.join(here.home, "run", "waiting", id + ".json");
  assert.equal(fs.existsSync(file), true);
  assert.deepEqual((await request(resident, "GET", queue, undefined, desktop)).json.waiting.map(row => row.id), [id]);
  const now = await request(resident, "POST", queue + "/" + id + "/now", undefined, desktop);
  assert.equal(now.status, 200, now.text);
  await until(() => !fs.existsSync(file), "The sent message's waiting copy stayed.", 20000);
  assert.deepEqual(await userRows(here, resident, session, 1).then(rows => rows.map(row => row.id)), [id]);
  await until(() => firstTold(here.agents.prompts()[0], "Wait for proof."), "It never reached the agent.", 20000);
});

test("an old unconfirmed handoff does not become safe to retry", { timeout: 45000 }, async t => {
  const session = "ses_oldHandoff";
  const id = "msg_oldHandoff";
  const { here } = await onAgents(t, "queue-legacy-handoff", [session], { start: false });
  const item = `kuvo/sessions/${session}/queue/${id}`;
  write(path.join(here.home, "run", "queues.json"), JSON.stringify({ [session]: { paused: true, held: [], handoff: [id], waiting: [{ id, text: "Pending.", at: 1 }] } }));
  const file = path.join(here.home, "run", "waiting", id + ".json");
  write(file, JSON.stringify({ id, text: "Pending.", delivery: "queue" }));
  const resident = await here.start().ready();
  assert.equal((await request(resident, "POST", item + "/now", undefined, desktop)).status, 502);
  assert.equal((await request(resident, "DELETE", item, undefined, desktop)).status, 502);
  assert.equal(fs.existsSync(file), true);
  assert.deepEqual(here.agents.prompts(), []);
});

test("the queue line follows its agent's line, and a conversation that isn't here has none", { timeout: 45000 }, async t => {
  const session = "ses_queue";
  const { record } = await busyOnAgents(t, "engine-queue-line", session);
  const route = "kuvo/sessions/" + session;
  const send = (id, words, delivery) => request(record, "POST", route + "/send", { id, words, delivery }, desktop);
  assert.equal((await send("msg_first", "Up next", "queue")).status, 200);
  assert.equal((await send("msg_second", "Afterwards", "queue")).status, 200);
  const reading = await openLine(record, "", route + "/queue/events", desktop);
  t.after(() => reading.close());
  const frames = reading.frames();
  assert.deepEqual((await frames.next()).value.items.map(item => item.id), ["msg_first", "msg_second"]);
  assert.deepEqual((await request(record, "GET", route + "/queue", undefined, desktop)).json, { paused: false, held: [] });
  assert.equal((await send("msg_third", "One more thing.", "queue")).status, 200);
  for (;;) {
    const { value } = await frames.next();
    if (value.items?.length === 3) {
      assert.deepEqual(value.items.map(({ id, words }) => [id, words]), [
        ["msg_first", "Up next"], ["msg_second", "Afterwards"], ["msg_third", "One more thing."],
      ]);
      break;
    }
  }
  const missing = await request(record, "GET", "kuvo/sessions/ses_missing/queue?items=1", undefined, desktop);
  assert.equal(missing.status, 200, missing.text);
  // (With what's said over the queue in each state: nothing, for a queue that isn't held (#5616).)
  assert.deepEqual(missing.json, { paused: false, held: [], items: null, bar: { running: {}, idle: {} } });
});

test("a reordered stopped queue drains in its new order once resumed", { timeout: 60000 }, async t => {
  const session = "ses_reorderInterleave";
  const { here, record } = await onAgents(t, "queue-slow-reorder", [session]);
  const base = `kuvo/sessions/${session}`;
  const queue = base + "/queue";
  const drafts = ["msg_a", "msg_b", "msg_c", "msg_d"];
  assert.equal((await request(record, "POST", base + "/stop", undefined, desktop)).status, 200);
  const add = id => request(record, "POST", queue + "/add", { id, words: "Draft " + id }, desktop);
  for (const id of drafts.slice(0, 3)) assert.equal((await add(id)).json.waits, true);
  const ordered = await request(record, "POST", queue + "/reorder", { item: drafts[2], anchor: drafts[1], before: true }, desktop);
  assert.equal(ordered.status, 200, ordered.text);
  assert.deepEqual(ordered.json.items.map(item => item.id), [drafts[0], drafts[2], drafts[1]]);
  assert.equal((await add(drafts[3])).json.waits, true);
  assert.equal((await request(record, "POST", queue + "/" + drafts[0] + "/now", undefined, desktop)).status, 200);
  assert.equal((await request(record, "POST", queue + "/resume", undefined, desktop)).status, 200);
  const expected = [drafts[0], drafts[2], drafts[1], drafts[3]];
  await until(() => here.agents.prompts().length === 4, () => "Not every draft reached the agent: " + JSON.stringify(here.agents.prompts()), 30000);
  assertPrompts(here.agents.prompts(), expected.map(id => "Draft " + id));
  assert.deepEqual(await here.agents.users(record, session), expected);
});

test("legacy waiting queues read and future formats are refused before removal or Resume", { timeout: 45000 }, async t => {
  const session = "ses_queue";
  const id = "msg_saved";
  const { here, record } = await onAgents(t, "engine-queue-format", [session]);
  const base = "kuvo/sessions/" + session;
  const queue = base + "/queue";
  assert.equal((await request(record, "POST", base + "/stop", {}, desktop)).status, 200);
  const saved = await request(record, "POST", base + "/send", { id, words: "Keep the notes.", delivery: "queue" }, desktop);
  assert.deepEqual(saved.json, { waits: true });
  const payload = path.join(here.home, "run", "waiting", id + ".json");
  const index = path.join(here.home, "run", "queues.json");
  const prompt = readJSON(payload);
  const book = readJSON(index);
  assert.equal(prompt.formatVersion, 1);
  assert.equal(book[session].formatVersion, 1);
  delete prompt.formatVersion;
  delete book[session].formatVersion;
  write(payload, JSON.stringify(prompt));
  const older = JSON.stringify(book);
  write(index, older);
  await until(async () => (await queueItems(record, session))?.some(item => item.id === id), "the legacy waiting row to be read");
  const future = JSON.stringify({ ...prompt, formatVersion: 2 });
  write(payload, future);
  for (const [method, route] of [["DELETE", queue + "/" + id], ["POST", queue + "/resume"]]) {
    const refused = await request(record, method, route, undefined, desktop);
    assert.equal(refused.status, 409, refused.text);
    assert.equal(refused.json.code, "unsupportedFormatVersion");
    assert.equal(fs.readFileSync(payload, "utf8"), future);
    assert.equal(fs.readFileSync(index, "utf8"), older);
  }
  assert.deepEqual(here.agents.prompts(), []);
  book[session].formatVersion = 2;
  const futureIndex = JSON.stringify(book);
  write(index, futureIndex);
  const refused = await request(record, "POST", queue + "/hold", {}, desktop);
  assert.equal(refused.status, 409, refused.text);
  assert.equal(refused.json.code, "unsupportedFormatVersion");
  assert.equal(fs.readFileSync(index, "utf8"), futureIndex);
});

test("the next queued message waits for the agent's turn to end", { timeout: 45000 }, async t => {
  const session = "ses_laterDrain";
  const { here, record } = await onAgents(t, "drain-after-turn", [session]);
  here.agents.script("Long task", [said("Working"), { until: "long-done" }]);
  const send = (id, words, delivery) => request(record, "POST", `kuvo/sessions/${session}/send`, { id, words, delivery }, desktop);
  assert.equal((await send("msg_long", "Long task", "steer")).status, 200);
  await until(() => here.agents.prompts().length === 1, "Its turn never started.", 20000);
  for (const [id, words] of [["msg_first", "First."], ["msg_second", "Second."]]) assert.equal((await send(id, words, "queue")).status, 200);
  await new Promise(resolve => setTimeout(resolve, 1000));
  assertPrompts(here.agents.prompts(), ["Long task"]);
  here.agents.go("long-done");
  await until(() => here.agents.prompts().length === 3, () => "The queued messages never went: " + JSON.stringify(here.agents.prompts()), 20000);
  assertPrompts(here.agents.prompts(), ["Long task", "First.", "Second."]);
  assert.deepEqual(here.agents.sent("session/cancel"), []);
});

test("after a failure only your own message to steer opens the queue again", { timeout: 45000 }, async t => {
  const session = "ses_afterFailure";
  const { here, record } = await onAgents(t, "queue-written-by-you", [session, "ses_writer"]);
  here.agents.script("Fails now", [said("Trying"), { until: "fail-now" }, { error: { code: -32603, message: "It failed." } }]);
  const route = `kuvo/sessions/${session}`;
  const send = (id, body) => request(record, "POST", route + "/send", { id, ...body }, desktop);
  assert.equal((await send("msg_fails", { words: "Fails now", delivery: "steer" })).status, 200);
  await until(() => here.agents.prompts().length === 1, "Its turn never started.", 20000);
  assert.equal((await send("msg_queue", { words: "Later.", delivery: "queue" })).status, 200);
  here.agents.go("fail-now");
  const queue = () => request(record, "GET", route + "/queue", undefined, desktop);
  await until(async () => (await queue()).json?.paused, "The failed turn did not hold its queue.", 20000, 100);
  // Another agent's letter isn't yours: it waits.
  const letter = await request(record, "POST", "kuvo/agent-tools",
    { name: "send_message", session: "ses_writer", arguments: { to: session, text: "A letter about it." } }, desktop);
  assert.equal(letter.status, 200, letter.text);
  await new Promise(resolve => setTimeout(resolve, 500));
  assert.equal((await queue()).json.paused, true);
  assertPrompts(here.agents.prompts(), ["Fails now"]);
  assert.equal((await send("msg_yours", { words: "Try with the new model.", delivery: "steer" })).status, 200);
  await until(async () => (await queue()).json?.paused === false, "Your steer did not open the queue.", 20000, 100);
  await until(() => here.agents.prompts().some(text => text.includes("Try with the new model.")), "Your steer never reached the agent.", 20000);
});

test("Stop pauses a queued message ahead of Resume while a steer reaches its running turn", { timeout: 45000 }, async t => {
  const session = "ses_stopOrder";
  const { here, record } = await busyOnAgents(t, "stop-inbox-order", session, undefined, { takesSteers: true });
  const base = `kuvo/sessions/${session}`;
  const send = (id, words, delivery) => request(record, "POST", base + "/send", { id, words, delivery }, desktop);
  assert.equal((await send("msg_later", "Later.", "queue")).status, 200);
  assert.equal((await send("msg_next", "Next.", "steer")).status, 200);
  await until(() => here.agents.prompts().includes("Next."),
    () => "The steer never reached the running turn: " + JSON.stringify(here.agents.heard().slice(-8)), 20000);
  await until(async () => (await queueItems(record, session))?.every(row => row.id !== "msg_next"),
    "The running turn never took the steer.");
  const stopped = await request(record, "POST", base + "/stop", undefined, desktop);
  assert.equal(stopped.status, 200, stopped.text);
  assert.deepEqual(stopped.json, { paused: true, held: [] });
  await until(() => here.agents.sent("session/cancel").length === 1, "Stop never stopped its turn.", 20000);
  const held = await until(async () => {
    const items = await queueItems(record, session);
    return items?.length === 1 && items;
  }, "the queue to show the waiting message");
  assert.deepEqual(held.map(row => [row.id, row.held, row.delivery]), [["msg_later", false, "queue"]]);
  assertPrompts(here.agents.prompts(), ["Keep busy", "Next."]);
  const resumed = await request(record, "POST", base + "/queue/resume", undefined, desktop);
  assert.equal(resumed.json.paused, false, resumed.text);
  await until(() => here.agents.prompts().includes("Later."), "The waiting message never went once resumed.", 20000);
  await until(async () => (await request(record, "GET", base + "/queue", undefined, desktop)).json?.held.length === 0,
    "the queue to clear its held item after delivery");
  assertPrompts(here.agents.prompts(), ["Keep busy", "Next.", "Later."]);
});

// Stop names the turn the app showed. Coming as the message that waited begins its own turn, it
// leaves that one going and holds only what still waits. A session someone started is the same:
// not noted as stopped, so its lead isn't told it was.
for (const [whose, metadata] of [["you write to", undefined], ["another session started", { kuvo: { startedBy: "ses_lead" } }]]) {
  test(`a Stop for a turn that ended leaves the next one running, in a conversation ${whose}`, { timeout: 60000 }, async t => {
    const session = "ses_stopLate";
    const { here } = await onAgents(t, "stop-late", [[session, metadata ? { metadata } : {}], "ses_lead"], { start: false });
    here.agents.script("The first", [said("One."), { until: "end-first" }]);
    here.agents.script("The second", [said("Two."), { until: "end-second" }, said("Done.")]);
    const record = await here.start().ready();
    const base = `kuvo/sessions/${session}`;
    const call = (method, at, body) => request(record, method, at, body, desktop);
    const turn = async () => (await call("GET", "kuvo/agents/api/session/active")).json.data[session]?.turn;
    const told = text => here.agents.prompts().filter(prompt => prompt.includes(text)).length;
    const marks = path.join(here.home, "run", "work", "stopped.json");
    const noted = () => fs.existsSync(marks) && session in readJSON(marks);
    assert.equal((await call("POST", base + "/send", { id: "msg_first", words: "The first", delivery: "steer" })).status, 200);
    await until(() => told("The first") === 1, "The first turn never started.", 20000);
    assert.equal(await turn(), "msg_first");
    assert.equal((await call("GET", base + "/open")).json.turn, "msg_first");
    for (const [id, words] of [["msg_second", "The second"], ["msg_third", "The third"]]) {
      assert.equal((await call("POST", base + "/send", { id, words, delivery: "queue" })).status, 200);
    }
    here.agents.go("end-first");
    await until(() => told("The second") === 1, "The message that waited never started.", 20000);
    assert.equal(await turn(), "msg_second");

    const stopped = await call("POST", base + "/stop", { items: [], turn: "msg_first" });
    assert.equal(stopped.status, 200, stopped.text);
    assert.equal(stopped.json.paused, true);
    assert.equal(await turn(), "msg_second", "The turn under way was stopped.");
    here.agents.go("end-second");
    const idles = async () => (await here.agents.rows(record, session)).filter(row => row.type === "idle").map(row => row.outcome);
    await until(async () => (await idles()).length === 2, "The second turn never ended.", 20000);
    assert.deepEqual((await idles()), ["succeeded", "succeeded"]);
    assert.equal(here.agents.sent("session/cancel").length, 0);
    assert.equal(noted(), false, "It was noted as stopped.");
    assert.deepEqual((await queueItems(record, session)).map(row => row.id), ["msg_third"]);

    // The turn it names, once that's the one under way, stops as ever.
    here.agents.script("The third", [said("Three."), "hang"]);
    assert.equal((await call("POST", base + "/queue/resume")).status, 200);
    await until(() => told("The third") === 1, "What waited never went once resumed.", 20000);
    assert.equal((await call("POST", base + "/stop", { turn: "msg_third" })).status, 200);
    await until(() => here.agents.sent("session/cancel").length === 1, "Stop never stopped its turn.", 20000);
    assert.equal(noted(), Boolean(metadata));
    for (const text of ["The first", "The second", "The third"]) assert.equal(told(text), 1, text);
  });
}

for (const action of ["Resume", "Steer", "Send Now"]) {
  test(`Stop and ${action} drain several waiting messages in the displayed order, once each`, { timeout: 60000 }, async t => {
    const session = "ses_stopSeveral";
    const { here, record } = await busyOnAgents(t, "stop-several-inbox", session);
    const base = `kuvo/sessions/${session}`;
    const send = (id, delivery) => request(record, "POST", base + "/send", { id, words: id, delivery }, desktop);
    for (const id of ["msg_next", "msg_second", "msg_later"]) {
      const sent = await send(id, "queue");
      assert.equal(sent.status, 200, sent.text);
    }
    const stopped = await request(record, "POST", base + "/stop", undefined, desktop);
    assert.equal(stopped.status, 200, stopped.text);
    assert.deepEqual(stopped.json, { paused: true, held: [] });
    await until(async () => (await here.agents.rows(record, session)).some(row =>
      row.type === "idle" && row.outcome === "interrupted"), "The stopped turn never ended.", 20000);
    const expected = ["msg_next", "msg_second", "msg_later"];
    assert.deepEqual((await queueItems(record, session)).map(row => row.id), expected);
    assertPrompts(here.agents.prompts(), ["Keep busy"]);
    const route = action === "Resume" ? "/queue/resume" : "/queue/msg_second/" + (action === "Steer" ? "steer" : "now");
    const resumed = await request(record, "POST", base + route, undefined, desktop);
    assert.equal(resumed.status, 200, resumed.text);
    await until(() => here.agents.prompts().length >= 4,
      () => "Not every message reached the agent: " + JSON.stringify(here.agents.prompts()), 30000);
    // The explicit selection goes first; all other messages retain their relative order.
    const delivered = action === "Resume" ? expected : ["msg_second", "msg_next", "msg_later"];
    assertPrompts(here.agents.prompts(), ["Keep busy", ...delivered]);
    await until(async () => (await queueItems(record, session)).length === 0, "The queue did not empty.", 20000);
    assert.deepEqual(await here.agents.users(record, session), ["msg_keepBusy", ...delivered]);
  });
}

test("a restart finishes draining a resumed inbox-only queue in its saved order", { timeout: 60000 }, async t => {
  const session = "ses_restartHeld";
  const { here, record, box } = await busyOnAgents(t, "restart-held-inbox", session);
  const base = `kuvo/sessions/${session}`;
  const expected = ["msg_next", "msg_second", "msg_later"];
  for (const id of expected) {
    const sent = await request(record, "POST", base + "/send", {
      id, words: id, delivery: "queue",
    }, desktop);
    assert.equal(sent.status, 200, sent.text);
  }
  const stopped = await request(record, "POST", base + "/stop", undefined, desktop);
  assert.equal(stopped.status, 200, stopped.text);
  assert.deepEqual(stopped.json, { paused: true, held: [] });
  assert.deepEqual((await queueItems(record, session)).map(row => row.id), expected);
  await until(async () => (await here.agents.rows(record, session)).some(row =>
    row.type === "idle" && row.outcome === "interrupted"), "The stopped turn never ended.", 20000);
  await box.stop();
  // The resident stopped just after committing Resume, before advancing the first item.
  const index = path.join(here.home, "run", "queues.json");
  const saved = readJSON(index);
  saved[session].paused = false;
  delete saved[session].heldBy;
  saved[session].resumed = Date.now();
  write(index, JSON.stringify(saved));
  const after = await here.start().ready();
  await until(() => here.agents.prompts().length >= 4,
    () => "Not every message reached the agent: " + JSON.stringify(here.agents.prompts()), 30000);
  assertPrompts(here.agents.prompts(), ["Keep busy", ...expected]);
  await until(async () => (await queueItems(after, session)).length === 0, "The queue did not empty.", 20000);
  assert.deepEqual(await here.agents.users(after, session), ["msg_keepBusy", ...expected]);
});

test("a queue reordered during a turn drains in the displayed order without a Stop", { timeout: 60000 }, async t => {
  const session = "ses_reorderRunning";
  const { here } = await onAgents(t, "reorder-running-inbox", [session], { start: false });
  here.agents.script("Keep busy", [said("Working"), { until: "busy-done" }, said("Finished naturally")]);
  const record = await here.start().ready();
  const base = `kuvo/sessions/${session}`;
  const send = (id, words, delivery) => request(record, "POST", base + "/send", { id, words, delivery }, desktop);
  assert.equal((await send("msg_keepBusy", "Keep busy", "steer")).status, 200);
  await until(() => here.agents.prompts().length === 1, "Its turn never started.", 20000);
  for (const id of ["msg_a", "msg_b", "msg_c"]) assert.equal((await send(id, id, "queue")).status, 200);
  const ordered = await request(record, "POST", base + "/queue/reorder", { item: "msg_c", anchor: "msg_a", before: true }, desktop);
  assert.equal(ordered.status, 200, ordered.text);
  const expected = ["msg_c", "msg_a", "msg_b"];
  assert.deepEqual(ordered.json.items.map(item => item.id), expected);
  here.agents.go("busy-done");
  await until(() => here.agents.prompts().length >= 4,
    () => "Not every message reached the agent: " + JSON.stringify(here.agents.prompts()), 30000);
  assertPrompts(here.agents.prompts(), ["Keep busy", ...expected]);
  await until(async () => (await queueItems(record, session)).length === 0, "The queue did not empty.", 20000);
  assert.deepEqual(await here.agents.users(record, session), ["msg_keepBusy", ...expected]);
});

test("a reordered queue survives an older resident handing every waiting message over as a steer", { timeout: 60000 }, async t => {
  const session = "ses_reorderUpdate";
  const { here, record, box } = await busyOnAgents(t, "reorder-update", session);
  const base = `kuvo/sessions/${session}`;
  for (const id of ["msg_a", "msg_b", "msg_c"]) {
    const sent = await request(record, "POST", base + "/send", { id, words: id, delivery: "queue" }, desktop);
    assert.equal(sent.status, 200, sent.text);
  }
  const ordered = await request(record, "POST", base + "/queue/reorder", { item: "msg_c", anchor: "msg_a", before: true }, desktop);
  assert.equal(ordered.status, 200, ordered.text);
  const expected = ["msg_c", "msg_a", "msg_b"];
  assert.deepEqual(ordered.json.items.map(item => item.id), expected);
  await box.stop();
  // The interrupted request can appear in the next prompt's context.
  here.agents.forget("Keep busy");
  // Reproduce the earlier resident's handover when the turn can't be carried over.
  const file = path.join(here.home, "agents/sessions", session, "agent.json");
  const saved = readJSON(file);
  assert.deepEqual(saved.inbox.map(item => item.id), ["msg_a", "msg_b", "msg_c"]);
  for (const item of saved.inbox) Object.assign(item, { held: true, delivery: "steer" });
  write(file, JSON.stringify(saved));
  const after = await here.start().ready();
  await until(() => here.agents.prompts().length >= 4,
    () => "Not every message reached the agent: " + JSON.stringify(here.agents.prompts()), 30000);
  // The first prompt after restart can include the previous turn's context.
  assert.deepEqual(here.agents.prompts().map(text => text.split("\n").at(-1)), ["Keep busy", ...expected]);
  await until(async () => (await queueItems(after, session)).length === 0, "The queue did not empty.", 20000);
  assert.deepEqual(await here.agents.users(after, session), ["msg_keepBusy", ...expected]);
});

test("the global queue line starts with a snapshot and reports holds and resumes", { timeout: 45000 }, async t => {
  const session = "ses_queueLine";
  // (A Hold holds what waits for a conversation at work.)
  const { record } = await busyOnAgents(t, "global-queue-line", session);
  const later = await request(record, "POST", `kuvo/sessions/${session}/send`, { id: "msg_later", words: "Later.", delivery: "queue" }, desktop);
  assert.equal(later.status, 200, later.text);
  const line = await openLine(record, "", "kuvo/sessions/queues/events", desktop);
  t.after(() => line.close());
  assert.equal(line.status, 200);
  const frames = line.frames();
  assert.deepEqual((await frames.next()).value, { queues: {} });
  const route = `kuvo/sessions/${session}/queue`;
  assert.equal((await request(record, "POST", route + "/hold", undefined, desktop)).status, 200);
  assert.deepEqual((await frames.next()).value, { queues: { [session]: { paused: true, held: [] } } });
  assert.equal((await request(record, "POST", route + "/resume", undefined, desktop)).status, 200);
  assert.deepEqual((await frames.next()).value, { queues: {} });
});

test("a paused queue stays paused when its last message is taken back", { timeout: 45000 }, async t => {
  const session = "ses_pausedEmpty";
  const item = "msg_theLast";
  const { here, record } = await busyOnAgents(t, "paused-empty-queue", session);
  const route = `kuvo/sessions/${session}/queue`;
  const call = (method, at, body) => request(record, method, at, body, desktop);
  assert.equal((await call("POST", `kuvo/sessions/${session}/send`, { id: item, words: "Last.", delivery: "queue" })).status, 200);
  assert.deepEqual((await call("POST", `kuvo/sessions/${session}/stop`)).json, { paused: true, held: [] });
  await until(async () => (await queueItems(record, session))?.some(row => row.id === item), "the waiting item to show in the queue");
  assert.equal((await call("DELETE", route + "/" + item)).status, 200);
  const empty = await until(async () => {
    const found = await call("GET", route);
    const items = await queueItems(record, session);
    return found.json?.held.length === 0 && items?.length === 0 && found.json;
  }, "the waiting item to leave the queue");
  assert.deepEqual(empty, { paused: true, held: [] });
  const late = { id: "msg_late", text: "One more thing." };
  const saved = await call("POST", route + "/add", late);
  assert.equal(saved.status, 200, saved.text);
  assert.equal(saved.json.waits, true);
  assert.deepEqual(saved.json.waiting.map(row => row.id), [late.id]);
  const repeated = await call("POST", route + "/add", late);
  assert.equal(repeated.status, 200, repeated.text);
  assert.deepEqual(repeated.json.waiting.map(row => row.id), [late.id]);
  const next = { id: "msg_next", text: "Use the new notes." };
  assert.equal((await call("POST", route + "/add", next)).json.waits, true);
  const removed = await call("DELETE", route + "/" + late.id);
  assert.equal(removed.status, 200, removed.text);
  assert.deepEqual(removed.json.waiting.map(row => row.id), [next.id]);
  assert.deepEqual((await call("DELETE", route + "/" + late.id)).json, removed.json);
  const ack = await call("POST", route + "/" + late.id + "/ack", { receipt: removed.json.removed.receipt });
  assert.equal(ack.status, 200, ack.text);
  assert.equal((await call("DELETE", route + "/" + late.id)).status, 404);
  assert.equal(fs.existsSync(path.join(here.home, "run", "waiting", late.id + ".json")), false);
  assertPrompts(here.agents.prompts(), ["Keep busy"]);
  const sent = await call("POST", route + "/" + next.id + "/now");
  assert.deepEqual(sent.json, { paused: false, held: [] });
  await until(() => here.agents.prompts().includes(next.text), "Send Now never reached the agent.", 20000);
  assertPrompts(here.agents.prompts(), ["Keep busy", next.text]);
});

test("Stop on an empty queue keeps two later messages waiting and releases them one turn at a time", { timeout: 45000 }, async t => {
  const session = "ses_stopEmpty";
  const { here } = await onAgents(t, "stop-while-empty", [session], { start: false });
  let record;
  const base = `kuvo/sessions/${session}`;
  const queue = base + "/queue";
  try {
    // The ACP fixture logs a prompt before reading its script. Install both
    // scripts before sending so the running agent cannot read a partial rewrite.
    here.agents.script("Keep busy", [said("Working"), "hang"]);
    here.agents.script("msg_firstLate", [said("First"), { until: "first-done" }]);
    record = await here.start().ready();
    const sent = await request(record, "POST", base + "/send",
      { id: "msg_keepBusy", words: "Keep busy", delivery: "steer" }, desktop);
    assert.equal(sent.status, 200, sent.text);
    // Stop the live turn, not merely a prompt the stand-in has received.
    await until(async () => (await here.agents.rows(record, session)).some(row =>
      row.type === "assistant" && row.content?.some(block => block.type === "text" && block.text === "Working")),
      "The busy turn never appeared in the transcript.", 20000);
    const stop = await request(record, "POST", base + "/stop", undefined, desktop);
    assert.equal(stop.status, 200, stop.text);
    assert.deepEqual(stop.json, { paused: true, held: [] });
    for (const id of ["msg_firstLate", "msg_secondLate"]) {
      const add = await request(record, "POST", base + "/send", { id, words: id, delivery: "queue" }, desktop);
      assert.deepEqual(add.json, { waits: true });
    }
    const items = await until(async () => {
      const items = await queueItems(record, session);
      return items?.length === 2 && items;
    }, "both saved messages to be listed");
    assert.deepEqual(items.map(row => [row.id, row.on]), [["msg_firstLate", "box"], ["msg_secondLate", "box"]]);
    assertPrompts(here.agents.prompts(), ["Keep busy"]);
    const resume = await request(record, "POST", queue + "/resume", undefined, desktop);
    assert.equal(resume.status, 200, resume.text);
    await until(() => here.agents.prompts().length === 2, "The first saved message never went.", 20000);
    await new Promise(resolve => setTimeout(resolve, 500));
    assertPrompts(here.agents.prompts(), ["Keep busy", "msg_firstLate"]);
    here.agents.go("first-done");
    await until(() => here.agents.prompts().length === 3, "the second message to follow the completed turn", 20000);
    assertPrompts(here.agents.prompts(), ["Keep busy", "msg_firstLate", "msg_secondLate"]);
  } catch (error) {
    const snapshot = record ? await Promise.allSettled([
      request(record, "GET", queue, undefined, desktop),
      here.agents.rows(record, session),
    ]) : [];
    const [queueState, timeline] = snapshot.map(result =>
      result.status === "fulfilled" ? result.value : String(result.reason));
    let agent;
    try { agent = here.agents.heard(); } catch (error) { agent = String(error); }
    t.diagnostic(JSON.stringify({ queue: queueState, timeline, agent }));
    throw error;
  }
});

test("Steer on a held queue sends only that message into the running turn and starts a saved draft when selected", { timeout: 45000 }, async t => {
  const session = "ses_steerHeld";
  const { here } = await onAgents(t, "steer-held-queue", [session], { start: false });
  here.agents.script("Keep busy", here.agents.waitsOnHelper("busy-done"));
  const record = await here.start().ready();
  const base = `kuvo/sessions/${session}`;
  const queue = base + "/queue";
  assert.equal((await request(record, "POST", base + "/send", { id: "msg_keepBusy", words: "Keep busy", delivery: "steer" }, desktop)).status, 200);
  await until(() => firstTold(here.agents.prompts()[0], "Keep busy"), "Its turn never started.", 20000);
  here.agents.takesSteers("Keep busy");
  for (const id of ["msg_one", "msg_two"]) {
    assert.equal((await request(record, "POST", base + "/send", { id, words: id, delivery: "queue" }, desktop)).status, 200);
  }
  // Hold the queue without stopping the running turn. Steer while it runs sends that one message
  // into the turn (its agent takes them while it waits on a subagent) and leaves the rest held.
  assert.equal((await request(record, "POST", queue + "/hold", undefined, desktop)).json.paused, true);
  const steer = id => request(record, "POST", `${queue}/${id}/steer`, undefined, desktop);
  const steered = await steer("msg_two");
  assert.equal(steered.status, 200, steered.text);
  await until(() => here.agents.prompts().includes("msg_two"),
    () => "The steered message didn't reach the running turn: " + JSON.stringify(here.agents.heard().slice(-8)), 20000);
  assert.equal(steered.json.paused, true, steered.text);
  await until(async () => (await queueItems(record, session))?.map(row => row.id).join() === "msg_one",
    "Only the steered message should leave the held queue.");
  here.agents.go("busy-done");
  await until(async () => (await here.agents.rows(record, session)).some(row => row.type === "idle"),
    "The busy turn never ended.", 20000);
  assert.equal((await steer("msg_missing")).status, 404);
  assert.deepEqual((await queueItems(record, session)).map(row => row.id), ["msg_one"]);
  // A draft saved while held waits until selected, then goes. Once the queue has resumed, what it
  // held goes too, once.
  here.agents.script("Take this next.", [said("Draft started"), { until: "saved-done" }]);
  const saved = await request(record, "POST", queue + "/add", { id: "msg_saved", text: "Take this next." }, desktop);
  assert.equal(saved.json.waits, true);
  assertPrompts(here.agents.prompts(), ["Keep busy", "msg_two"]);
  const advance = await steer("msg_saved");
  assert.equal(advance.status, 200, advance.text);
  assert.deepEqual(advance.json, { paused: false, held: [] });
  await until(() => here.agents.prompts().includes("Take this next."), "The saved draft never reached the agent.", 20000);
  here.agents.go("saved-done");
  await until(() => here.agents.prompts().includes("msg_one"), "The held message never went once resumed.", 20000);
  assertPrompts(here.agents.prompts(), ["Keep busy", "msg_two", "Take this next.", "msg_one"]);
  assert.deepEqual(await here.agents.users(record, session), ["msg_keepBusy", "msg_two", "msg_saved", "msg_one"]);
});

test("the composer saves a queued prompt while stopped and Send Now interrupts for its accepted prompt", { timeout: 45000 }, async t => {
  const session = "ses_composerNow";
  const { here, record } = await busyOnAgents(t, "composer-send-now", session);
  const base = `kuvo/sessions/${session}`;
  const send = (id, words, delivery) => request(record, "POST", base + "/send", { id, words, delivery }, desktop);
  assert.equal((await request(record, "POST", base + "/stop", undefined, desktop)).status, 200);
  await until(() => here.agents.sent("session/cancel").length === 1, "Stop never stopped its turn.", 20000);
  const wait = await send("msg_waits", "After the other turn.", "queue");
  assert.deepEqual(wait.json, { waits: true });
  const now = await send("msg_goNow", "Stop and use the new copy.", "now");
  assert.equal(now.status, 200, now.text);
  await until(() => here.agents.prompts().includes("Stop and use the new copy."), "Send Now never reached the agent.", 20000);
  assertPrompts(here.agents.prompts(), ["Keep busy", "Stop and use the new copy."]);
  const left = await request(record, "GET", base + "/queue", undefined, desktop);
  assert.equal(left.json.paused, false);
  assert.deepEqual(left.json.waiting.map(row => row.id), ["msg_waits"]);
});

test("a restart resumes the first saved draft and failure holds the next", { timeout: 60000 }, async t => {
  const session = "ses_restartWaiting";
  const [one, two] = ["msg_first", "msg_second"];
  const { here } = await onAgents(t, "waiting-after-restart", [session], { start: false });
  here.agents.script(one, [said("Trying"), { error: { code: -32603, message: "The run failed." } }]);
  const child = here.start();
  let record = await child.ready();
  const base = `kuvo/sessions/${session}`;
  const route = base + "/queue";
  assert.deepEqual((await request(record, "POST", base + "/stop", undefined, desktop)).json, { paused: true, held: [] });
  for (const id of [one, two]) assert.equal((await request(record, "POST", route + "/add", { id, text: id }, desktop)).json.waits, true);
  await child.stop();
  const index = path.join(here.home, "run", "queues.json");
  const saved = readJSON(index);
  saved[session].paused = false;
  delete saved[session].heldBy;
  write(index, JSON.stringify(saved));
  record = await here.start().ready();
  const held = await until(async () => {
    const result = await request(record, "GET", route, undefined, desktop);
    return result.json?.paused && result.json.waiting?.length === 1 && result.json;
  }, "the failed turn to pause the saved queue", 20000, 100);
  assert.deepEqual(held.waiting.map(row => row.id), [two]);
  assertPrompts(here.agents.prompts(), [one]);
  assert.equal((await request(record, "POST", route + "/resume", undefined, desktop)).status, 200);
  await until(() => here.agents.prompts().length === 2, "The next saved draft never went.", 20000);
  assertPrompts(here.agents.prompts(), [one, two]);
});

test("a usage limit stops the queue until Resume, which a restart keeps", { timeout: 60000 }, async t => {
  const session = "ses_limitWithoutReset";
  const { here } = await onAgents(t, "queue-limit-missed", [session], { start: false });
  here.agents.script("Over the limit", [said("Working"), { error: { code: -32003, message: "The model reached its usage limit." } }]);
  const resident = here.start();
  let record = await resident.ready();
  const route = `kuvo/sessions/${session}/queue`;
  assert.equal((await request(record, "POST", `kuvo/sessions/${session}/send`, { id: "msg_overLimit", words: "Over the limit", delivery: "steer" }, desktop)).status, 200);
  const file = path.join(here.home, "run", "queues.json");
  await until(() => {
    try { return readJSON(file)?.[session]?.limitStop; } catch { return false; }
  }, "The limit didn't stop the queue.", 20000, 50);
  assert.match((await request(record, "GET", route, undefined, desktop)).json.line, /provider didn't say when/);
  assert.deepEqual((await request(record, "POST", route + "/resume", undefined, desktop)).json, { paused: false, held: [] });
  await resident.stop();
  record = await here.start().ready();
  assert.deepEqual((await request(record, "GET", route, undefined, desktop)).json, { paused: false, held: [] });
});

test("a usage limit that says when it resets shows the time, and Resume goes on", { timeout: 60000 }, async t => {
  const session = "ses_limitScan";
  const { here } = await onAgents(t, "queue-limit-scan", [session], { start: false });
  const message = "Rate limit reached. Try again in 2h 30m.";
  here.agents.script("Over the limit", [said("Working"), { until: "limit-now" }, { error: { code: -32003, message } }]);
  write(path.join(here.home, "box", "time-zone.json"), JSON.stringify({ zone: "Pacific/Honolulu" }));
  const record = await here.start().ready();
  const base = `kuvo/sessions/${session}`;
  const route = base + "/queue";
  const send = (id, words, delivery) => request(record, "POST", base + "/send", { id, words, delivery }, desktop);
  assert.equal((await send("msg_overLimit", "Over the limit", "steer")).status, 200);
  await until(() => here.agents.prompts().length === 1, "Its turn never started.", 20000);
  assert.equal((await send("msg_limitHead", "Next", "queue")).status, 200);
  const at = Date.now();
  here.agents.go("limit-now");
  const time = value => new Intl.DateTimeFormat("en-US", { timeZone: "Pacific/Honolulu", hour: "numeric", minute: "2-digit" }).format(value);
  const line = await until(async () => (await request(record, "GET", route, undefined, desktop)).json?.line, "The limit never showed.", 20000, 100);
  // (Within the minute it was said.)
  const resets = [at, at + 60_000].map(when => time(when + 2.5 * 3_600_000));
  // (What it said is the agent's words or the box's own: the time is what the app shows.)
  assert.ok(line.includes(" It resets at ") && resets.some(when => line.endsWith(when + ".")), line);
  assertPrompts(here.agents.prompts(), ["Over the limit"]);
  assert.deepEqual((await request(record, "POST", route + "/resume", undefined, desktop)).json, { paused: false, held: [] });
  await until(() => here.agents.prompts().includes("Next"), "Resume never sent the next message.", 20000);
});

test("Stop keeps named late messages on disk and Resume forgets the ones still missing", { timeout: 60000 }, async t => {
  const session = "ses_stopArrivals";
  const { here, record: before, box } = await busyOnAgents(t, "stop-arrivals", session);
  const route = "kuvo/sessions/" + session;
  const send = (resident, id) => request(resident, "POST", route + "/send", { id, words: id, delivery: "steer" }, desktop);
  const [first, second, untilResumed, free] = ["msg_arriveFirst", "msg_arriveSecond", "msg_afterResume", "msg_unnamed"];
  const stop = await request(before, "POST", route + "/stop", { items: [first, second, untilResumed] }, desktop);
  assert.equal(stop.status, 200, stop.text);
  assert.deepEqual((await send(before, first)).json, { waits: true });
  // Stop accepts the interrupt before the native agent has finished its turn.
  // Restart after that interruption actually settles, not while the old
  // controller is still recording its last rows.
  const ended = async (resident, id, outcome) => {
    const rows = await here.agents.rows(resident, session);
    const start = rows.findIndex(row => row.type === "user" && row.id === id);
    return start >= 0 && rows.slice(start + 1).some(row => row.type === "idle" && row.outcome === outcome);
  };
  await until(() => ended(before, "msg_keepBusy", "interrupted"), "The stopped turn never ended.", 20000, 50);
  await box.stop();
  const after = await here.start().ready();
  assert.deepEqual((await send(after, second)).json, { waits: true });
  const waiting = await request(after, "GET", route + "/queue?items=1", undefined, desktop);
  assert.equal(waiting.status, 200, waiting.text);
  assert.deepEqual(waiting.json.held, [first, second]);
  assert.deepEqual(waiting.json.waiting.map(row => row.id), [first, second]);
  assertPrompts(here.agents.prompts(), ["Keep busy"]);
  const notNamed = await send(after, free);
  assert.equal(notNamed.status, 200, notNamed.text);
  await until(() => here.agents.prompts().includes(free), "An unnamed message didn't go.", 20000);
  await until(() => ended(after, free, "succeeded"), "An unnamed message didn't finish.", 20000, 50);
  const resume = await request(after, "POST", route + "/queue/resume", {}, desktop);
  assert.equal(resume.status, 200, resume.text);
  const late = await send(after, untilResumed);
  assert.equal(late.status, 200, late.text);
  await until(() => here.agents.prompts().includes(untilResumed), "A message named by Stop and sent after Resume didn't go.", 20000);
});

test("the same desktop send recovers a reply lost after its agent took it, with one message", { timeout: 60000 }, async t => {
  const session = "ses_recovery";
  const { here } = await onAgents(t, "engine-retry", [[session, { title: "Restart" }]], { start: false });
  here.agents.script("One copy", [said("On it"), "hang"]);
  const first = here.start();
  const initial = await first.ready();
  const route = "kuvo/sessions/" + session + "/send";
  const message = { id: "msg_lostReply", words: "One copy", delivery: "queue" };
  const headers = { ...desktop, "idempotency-key": message.id };
  const original = request(initial, "POST", route, message, headers).catch(() => null);
  await until(() => here.agents.prompts().length === 1, "It never reached the agent.", 20000);
  first.child.kill("SIGKILL");
  await first.exited;
  await original;
  const resumed = await here.start().ready();
  const sent = await request(resumed, "POST", route, message, headers);
  assert.equal(sent.status, 200, sent.text);
  assert.deepEqual(sent.json, {});
  assert.deepEqual((await request(resumed, "POST", route, message, headers)).json, sent.json);
  assert.deepEqual(await here.agents.users(resumed, session), [message.id]);
  assert.equal(here.agents.prompts().length, 1);
});

test("a new chat keeps its session marks and appears in the local session list", { timeout: 45000 }, async t => {
  const { here, record: resident } = await onAgents(t, "engine-start");
  const started = await request(resident, "POST", "kuvo/sessions",
    { title: "New conversation", chat: true, approval: "askFirst", model: { providerID: "antigravity", id: "acp-test" } }, desktop);
  assert.equal(started.status, 200, started.text);
  assert.equal(started.json.title, "New conversation");
  assert.equal(started.json.project, null);
  assert.equal(path.resolve(started.json.folder), path.join(here.home, "chats"));
  const info = (await request(resident, "GET", `kuvo/agents/api/session/${started.json.session}`, undefined, desktop)).json.data;
  assert.equal(path.resolve(info.metadata.kuvo.chat), path.join(here.home, "chats"));
  assert.equal(info.metadata.kuvo.approval, "askFirst");

  const watch = Buffer.from(JSON.stringify({
    sessions: "kuvo/sessions/list/events",
    setup: "kuvo/setup/sessions/events",
  })).toString("base64url");
  const line = await openLine(resident, "?watch=" + watch, undefined, desktop);
  t.after(() => line.close());
  let local = false;
  let published = false;
  for await (const frame of line.frames()) {
    const facts = frame.t === "sessions" && frame.d?.sessions?.[started.json.session];
    if (facts) {
      assert.equal(facts.kind, "chat");
      assert.equal(facts.title, "New conversation");
      local = true;
    }
    const row = frame.t === "setup" && frame.d?.sessions?.find(row => row.id === started.json.session);
    if (row) {
      assert.equal(row.facts.title, "New conversation");
      assert.equal(row.here, true);
      published = true;
    }
    if (local && published) return;
  }
  assert.fail("the new chat did not reach both lists on the line");
});

test("archived groups keep Chats and the names of removed projects", { timeout: 45000 }, async t => {
  const { here } = await onAgents(t, "archive-titles", [], { start: false });
  const project = path.join(here.home, "project-folder");
  const chats = path.join(here.home, "chats");
  write(path.join(here.home, "box/projects.json"), JSON.stringify({
    projects: [{ directory: project, folders: [], name: "The original name", removed: true }],
  }));
  for (const [id, directory, notes] of [
    ["ses_oldProject", project, {}], ["ses_oldChat", chats, {}],
    ["ses_oldSeat", chats, { seat: "grp_example" }], ["ses_oldRun", project, { engineFor: "ses_oldProject" }],
  ]) {
    here.agents.seed(id, { directory, metadata: { "kuvo.archived": true, kuvo: notes } });
  }
  const resident = await here.start().ready();
  const listing = await until(async () => {
    const response = await request(resident, "GET", "kuvo/sessions/list", undefined, desktop);
    return response.json?.archivedGroups?.length && response.json;
  }, "the list to publish the archived groups");
  assert.deepEqual(listing.archivedGroups, [
    { title: "Chats", kind: "chat", directory: "", sessions: ["ses_oldChat"] },
    { title: "The original name", kind: "project", directory: project, sessions: ["ses_oldProject"] },
  ]);
  assert.equal(listing.projects[project], undefined);
});

test("a bot's session only shows sustained reasoning and clears it after the tool starts", { timeout: 60000 }, async t => {
  const bot = "bot_reasoning";
  const id = "ses_reasoning";
  const { here } = await onAgents(t, "engine-session-thinking", [], { start: false });
  const directory = path.join(here.home, "bots", bot);
  here.agents.seed(id, { directory });
  write(path.join(directory, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Reader" }));
  write(path.join(directory, "session"), id);
  const thought = { update: { sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "Hmm." } } };
  const tool = toolCallId => ({ update: { sessionUpdate: "tool_call", toolCallId, kind: "read", title: "Read notes", status: "in_progress", rawInput: { path: "notes.txt" } } });
  here.agents.script("Think it over", [thought, tool("t1"), { until: "think-again" }, thought, { until: "tool-again" }, tool("t2"), "hang"]);
  const record = await here.start().ready();
  const facts = async () => {
    const list = await request(record, "GET", "kuvo/sessions/list", undefined, desktop);
    assert.equal(list.status, 200, list.text);
    return list.json.sessions[id];
  };
  assert.equal((await facts()).thinking, undefined);
  assert.equal((await request(record, "POST", `kuvo/sessions/${id}/send`, { id: "msg_think", words: "Think it over", delivery: "steer" }, desktop)).status, 200);
  await until(() => here.agents.prompts().length === 1, "Its turn never started.", 20000);
  await new Promise(resolve => setTimeout(resolve, 2200));
  assert.equal((await facts()).thinking, undefined);
  const began = performance.now();
  here.agents.go("think-again");
  await until(async () => (await facts()).thinking === true, "the long stretch of reasoning to show", 10000, 50);
  assert.ok(performance.now() - began >= 1900, "Thinking appeared before two seconds of reasoning.");
  const stopped = performance.now();
  here.agents.go("tool-again");
  await until(async () => (await facts()).thinking === undefined, "the tool to clear reasoning", 10000, 50);
  assert.ok(performance.now() - stopped >= 1400, "Thinking cleared before the grace period ended.");
  assert.equal((await facts()).running, true);
});

test("the session list starts in the most recent project and orders ties by name", { timeout: 45000 }, async t => {
  const { here } = await onAgents(t, "engine-list-project-order", [], { start: false });
  const catalog = [
    { directory: path.join(here.home, "aa"), name: "Project 10", updated: 42 },
    { directory: path.join(here.home, "zz"), name: "project 002", updated: 42 },
    { directory: path.join(here.home, "bb"), name: "First by name", updated: 1 },
  ];
  for (const [index, project] of catalog.entries()) {
    fs.mkdirSync(project.directory, { recursive: true });
    here.agents.seed("ses_project" + index, { directory: project.directory, updated: project.updated, messages: finished(project.updated) });
  }
  write(path.join(here.home, "box", "projects.json"), JSON.stringify({ projects: catalog.map(project => ({
    directory: project.directory, name: project.name, folders: [],
  })) }));
  const record = await here.start().ready();
  // (Once the agents' conversations are listed: before, only the names order the projects.)
  const list = await until(async () => {
    const read = await request(record, "GET", "kuvo/sessions/list", undefined, desktop);
    assert.equal(read.status, 200, read.text);
    return Object.keys(read.json.sessions ?? {}).length === catalog.length && read;
  }, "The agents' conversations were never listed.", 20000, 100);
  assert.deepEqual(list.json.projectOrder, [catalog[1].directory, catalog[0].directory, catalog[2].directory]);
  assert.equal(list.json.startProject, catalog[1].directory);
});

test("the recorded sidebar order follows the resident's session and project facts", { timeout: 45000 }, async t => {
  const fixture = readJSON(new URL("../vectors/session-lists.json", import.meta.url)).cases.find(row => row.expect.sidebar);
  const { here } = await onAgents(t, "sidebar-session-vector", [], { start: false });
  const origin = "/home/me/.kuvo-code";
  const rebase = folder => {
    if (folder.startsWith(origin + "/")) return path.join(here.home, folder.slice(origin.length + 1));
    if (folder.startsWith("/home/me/")) return path.join(here.home, "workspace", folder.slice("/home/me/".length));
    return folder;
  };
  const rebased = value => JSON.parse(JSON.stringify(value, (_key, field) => typeof field === "string" ? rebase(field) : field));
  // (Each a coding agent's conversation, as the agents keep it.)
  for (const session of rebased(fixture.sessions.filter(session => !fixture.box.botSessions.includes(session.id)))) {
    write(path.join(here.home, "agents/sessions", session.id, "session.json"), JSON.stringify({
      projectID: "fixture", agent: "build", model: { providerID: "antigravity", id: "acp-test" }, cost: 0,
      tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, ...session,
    }));
    write(path.join(here.home, "agents/sessions", session.id, "messages.json"), JSON.stringify(
      finished(session.time.updated).map((row, at) => ({ id: `msg_${session.id.slice(4)}${at}`, ...row }))));
  }
  write(path.join(here.home, "box", "projects.json"), JSON.stringify({ projects: rebased(fixture.box.projects) }));
  write(path.join(here.home, "box", "worktrees.json"), JSON.stringify({
    handedOver: Object.fromEntries(Object.entries(fixture.box.filed).map(([folder, project]) => [rebase(folder), rebase(project)])),
  }));
  const record = await here.start().ready();
  const reply = await until(async () => {
    const read = await request(record, "GET", "kuvo/sessions/list", undefined, desktop);
    return Object.keys(read.json?.sessions ?? {}).length && read;
  }, "The conversations were never listed.", 20000, 100);
  const rows = Object.entries(reply.json.sessions).filter(([, facts]) => !facts.archived && ["project", "chat"].includes(facts.kind));
  const newest = predicate => rows.filter(([, facts]) => predicate(facts))
    .sort(([, a], [, b]) => b.updated - a.updated).map(([id]) => id);
  const visible = {
    pinned: newest(facts => facts.pinned),
    chats: newest(facts => facts.kind === "chat"),
    projects: reply.json.projectOrder.map(directory => ({
      directory, sessions: newest(facts => facts.kind === "project" && facts.project === directory),
    })),
  };
  assert.deepEqual(visible, rebased(fixture.expect.sidebar));
});

test("session list cursors carry changes and tombstones, then read whole after a restart", { timeout: 60000 }, async t => {
  const [gone, kept] = ["ses_cursorGone", "ses_cursorKept"];
  const { here } = await onAgents(t, "engine-list-cursors", [], { start: false });
  here.agents.seed(gone, { title: "To delete", messages: finished(1) });
  here.agents.seed(kept, { title: "Before", messages: finished(1) });
  const first = here.start();
  let record = await first.ready();
  const list = since => request(record, "GET", "kuvo/sessions/list" + (since ? "?since=" + encodeURIComponent(since) : ""), undefined, desktop);
  const newest = await until(async () => {
    const initial = await openLine(record, "", "kuvo/sessions/list/events", desktop);
    const frame = (await initial.frames().next()).value;
    initial.close();
    return Object.keys(frame.sessions ?? {}).length === 2 && frame;
  }, "Both conversations were never listed.", 20000, 100);
  assert.equal(newest.full, true);
  assert.deepEqual(Object.keys(newest.sessions).sort(), [gone, kept]);
  const savedList = path.join(here.home, "run", "lists", "sessions.json");
  // (Once kept whole.)
  await until(() => {
    try { const book = readJSON(savedList); return !book.pending?.length && book.sessions?.[gone] && book.sessions?.[kept]; } catch { return false; }
  }, "the resident to retain its inventory", 20000, 50);
  const keptBytes = fs.readFileSync(savedList, "utf8");
  const routeArgs = ["route"];
  for (let reads = 0; reads < 2; reads++) {
    const requestPath = `kuvo/sessions/list?since=${encodeURIComponent(newest.at)}`;
    const routed = await here.command(routeArgs, JSON.stringify({ method: "GET", path: requestPath }));
    assert.equal(routed.code, 0, routed.log);
    const reply = JSON.parse(routed.text);
    assert.equal(reply.status, 200, routed.text);
    const local = JSON.parse(reply.body);
    assert.equal(local.at, newest.at);
    assert.deepEqual(local.sessions, {});
  }
  assert.equal(fs.readFileSync(savedList, "utf8"), keptBytes);
  const followedChanges = await openLine(record, `?since=${encodeURIComponent(newest.at)}`, "kuvo/sessions/list/events", desktop);
  t.after(() => followedChanges.close());
  const changes = followedChanges.frames();
  assert.deepEqual((await changes.next()).value.sessions, {});
  assert.equal((await request(record, "POST", `kuvo/sessions/${kept}/rename`, { title: "After" }, desktop)).status, 200);
  const changed = await until(async () => {
    const answer = await list(newest.at);
    return answer.json?.sessions?.[kept]?.title === "After" && answer.json;
  }, "The recorded cursor did not receive the session change.");
  const streamed = (await changes.next()).value;
  assert.equal(changed.full, undefined);
  assert.deepEqual(Object.keys(changed.sessions), [kept]);
  assert.equal(streamed.full, undefined);
  assert.deepEqual(streamed.sessions, changed.sessions);
  assert.equal((await request(record, "DELETE", `kuvo/sessions/${gone}`, undefined, desktop)).status, 200);
  const removed = await until(async () => {
    const answer = await list(changed.at);
    return answer.json?.gone?.includes(gone) && answer.json;
  }, "The recorded cursor did not receive its tombstone.");
  assert.deepEqual(removed.sessions, {});
  for (;;) {
    const { value } = await changes.next();
    if (value.gone) { assert.deepEqual(value.gone, [gone]); break; }
  }
  followedChanges.close();
  assert.deepEqual((await list(removed.at)).json.sessions, {});
  for (const since of ["another.1", removed.at.split(".")[0] + ".999999999", "unreadable"]) {
    const whole = (await list(since)).json;
    assert.equal(whole.full, true);
    assert.deepEqual(Object.keys(whole.sessions), [kept]);
    assert.equal(whole.gone, undefined);
  }
  // The current resident keeps changes and tombstones without replacing its
  // whole rollback seed. Wait for the durable revision, not a wall-clock sleep.
  const revision = Number(removed.at.split(".").at(-1));
  const index = path.join(here.home, "run", "lists", "sessions-v1.sqlite");
  await until(() => {
    if (readJSON(savedList).seq >= revision) return true;
    if (!fs.existsSync(index)) return false;
    const db = new DatabaseSync(index, { readOnly: true });
    try {
      return JSON.parse(db.prepare("SELECT facts FROM seed WHERE id=1").get()?.facts ?? "{}").seq >= revision;
    } finally { db.close(); }
  }, "the renamed conversation and removal to be kept");
  assert.equal(fs.readFileSync(savedList, "utf8"), keptBytes, "changing one conversation must not replace every conversation's saved list");
  await first.stop();
  record = await here.start().ready();
  const added = await request(record, "POST", "kuvo/sessions", { title: "Since restart", folder: here.home, model: { providerID: "antigravity", id: "acp-test" } }, desktop);
  assert.equal(added.status, 200, added.text);
  const current = await until(async () => {
    const answer = await list(removed.at);
    return answer.json?.full && answer.json.sessions?.[added.json.session] && answer.json;
  }, "The old process's cursor did not receive a new whole list.");
  assert.deepEqual(Object.keys(current.sessions).sort(), [kept, added.json.session].sort());
  assert.equal(current.sessions[added.json.session].title, "Since restart");
});

test("a project query accepts a Windows key while route paths keep their separator guard", { timeout: 45000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("project-page-query");
  const record = await here.start().ready();
  const route = "kuvo/sessions/page?project=";
  const key = "C:\\Kuvo\\projects\\Example";
  const page = await request(record, "GET", route + encodeURIComponent(key));
  assert.equal(page.status, 200, page.text);
  assert.deepEqual(page.json, { project: key, sessions: [], total: 0, more: null });
  // Chats and Pinned are paged by their own names, with none in them too; a cursor of neither's is refused.
  for (const list of ["chats", "pinned"]) {
    for (const cursor of ["", "&cursor=s5000.0", "&cursor=m5000.0"]) {
      const answer = await request(record, "GET", route + list + cursor);
      assert.equal(answer.status, 200, answer.text);
      assert.deepEqual(answer.json, { project: list, sessions: [], total: 0, more: null });
    }
    assert.equal((await request(record, "GET", route + list + "&cursor=x5000.0")).status, 400);
  }
  for (const badKey of ["C:\\Kuvo\\..\\Example", "/Kuvo/../Example"]) {
    assert.equal((await request(record, "GET", route + encodeURIComponent(badKey))).status, 400);
  }
  for (const segment of ["%2E%2E", "sessions%2Fpage", "sessions%5Cpage"]) {
    assert.equal((await request(record, "GET", "kuvo/" + segment + "/page")).status, 403);
  }
  assert.equal((await request(record, "GET", "api/fs/list?path=Kuvo%2F..")).status, 403);
});

test("a project file change refiles the saved inventory", { timeout: 45000 }, async t => {
  const session = "ses_rehomeProject";
  const { here } = await onAgents(t, "project-filing-from-disk", [], { start: false });
  const project = path.join(here.home, "work");
  const tree = path.join(here.home, "side-tree");
  for (const folder of [project, tree]) fs.mkdirSync(folder, { recursive: true });
  const projects = path.join(here.home, "box", "projects.json");
  const list = folders => JSON.stringify({ version: 1, projects: [{ directory: project, name: "Work", folders }] });
  write(projects, list([]));
  here.agents.seed(session, { directory: tree, title: "Ready to refile", messages: finished(1) });
  const record = await here.start().ready();
  const before = await until(async () => {
    const reply = await request(record, "GET", "kuvo/sessions/list", undefined, desktop);
    const found = reply.json?.sessions?.[session];
    // (A folder no project holds is a chat's until one does.)
    const unheld = found?.kind === "chat" && found.project === undefined;
    return unheld && reply.json;
  }, "the initial project filing", 20000, 100);
  write(projects + ".next", list([tree]));
  fs.renameSync(projects + ".next", projects);
  let latest;
  const changed = await until(async () => {
    const reply = await request(record, "GET", "kuvo/sessions/list?since=" + encodeURIComponent(before.at), undefined, desktop);
    latest = reply.json;
    return latest?.sessions?.[session]?.project === project && latest;
  }, () => `The project change did not refile the saved inventory: ${JSON.stringify(latest)}`, 8000);
  assert.deepEqual(Object.keys(changed.sessions), [session]);
  assert.deepEqual(changed.projects[project].shown, [session]);
  assert.equal(changed.projects[tree], undefined);
  const formerProject = path.join(here.home, "former-project");
  write(path.join(here.home, "box", "worktrees.json"), JSON.stringify({ handedOver: { [tree]: formerProject } }));
  const handedOver = await until(async () => {
    const reply = await request(record, "GET", "kuvo/sessions/list?since=" + encodeURIComponent(changed.at), undefined, desktop);
    return reply.json?.sessions?.[session]?.project === formerProject && reply.json;
  }, "the old Mac worktree record to refile its session", 8000);
  assert.deepEqual(handedOver.projects[formerProject].shown, [session]);
});

test("linked worktrees and their subfolders are filed under their project", { timeout: 45000 }, async t => {
  const { here } = await onAgents(t, "engine-worktree-history", [], { start: false });
  const project = path.join(here.home, "repository");
  const linked = path.join(here.home, "linked-tree");
  const nested = path.join(linked, "nested");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  write(path.join(project, "nested", "note.txt"), "Tracked.");
  git(env, project, "init", "-q");
  git(env, project, "add", "nested/note.txt");
  git(env, project, "commit", "-qm", "Fixture");
  git(env, project, "worktree", "add", "--quiet", "--detach", linked);
  write(path.join(here.home, "box", "projects.json"),
    JSON.stringify({ projects: [{ directory: project, name: "Repository" }, { directory: linked }] }));
  here.agents.seed("ses_linkedTree", { directory: linked, updated: 500, messages: finished(500) });
  here.agents.seed("ses_nestedTree", { directory: nested, updated: 400, messages: finished(400) });
  const record = await here.start().ready();
  const initial = await until(async () => {
    const read = (await request(record, "GET", "kuvo/sessions/list", undefined, desktop)).json;
    return Object.keys(read?.sessions ?? {}).length === 2 && read;
  }, "The conversations were never listed.", 20000, 100);
  assert.equal(initial.sessions.ses_linkedTree.project, project);
  assert.equal(initial.sessions.ses_nestedTree.project, project);
  assert.deepEqual(initial.projects[project].shown, ["ses_linkedTree", "ses_nestedTree"]);
  assert.equal(initial.projects[linked], undefined);
});

test("a project page grows in steps and keeps its running conversations first", { timeout: 60000 }, async t => {
  const { here } = await onAgents(t, "project-page", [], { start: false });
  const folder = path.join(here.home, "project");
  fs.mkdirSync(folder, { recursive: true });
  write(path.join(here.home, "box/projects.json"), JSON.stringify({ projects: [{ directory: folder, name: "Project" }] }));
  const day = number => "ses_page" + String(number).padStart(2, "0");
  for (let number = 1; number <= 80; number++) {
    here.agents.seed(day(number), { title: "Conversation " + number, directory: folder, updated: number, messages: finished(number) });
  }
  here.agents.seed("ses_pageChild", { title: "Subagent", directory: folder, parent: day(80), updated: 5, messages: finished(5) });
  here.agents.seed("ses_quietChild", { title: "Subagent", directory: folder, parent: day(80), updated: 20, messages: finished(20) });
  here.agents.script("Keep busy", [said("Working"), "hang"]);
  const started = here.start();
  const record = await started.ready();
  const call = async (method, route, body) => {
    try { return await request(record, method, route, body, desktop); }
    catch (error) { throw new Error(`${method} ${route}: ${error.message}\n${started.log()}`, { cause: error }); }
  };
  const busy = async id => {
    const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: "msg_busy" + id.slice(-2), words: "Keep busy", delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
  };
  await busy(day(1));
  let latest;
  const read = await until(async () => {
    const result = await call("GET", "kuvo/sessions/list");
    latest = { status: result.status, total: result.json?.projects?.[folder]?.total ?? null,
      running: result.json?.sessions?.[day(1)]?.running ?? null,
      projectCount: Object.keys(result.json?.projects ?? {}).length,
      sessionCount: Object.keys(result.json?.sessions ?? {}).length };
    return result.status === 200 && result.json.projects?.[folder]?.total === 80 && result.json.sessions?.[day(1)]?.running && result.json;
  }, () => `The resident did not file the project conversations: ${JSON.stringify(latest)}\n${started.log()}`, 20000, 80);
  const project = read.projects[folder];
  assert.deepEqual(project.shown, [day(1), day(80), day(79), day(78), day(77), day(76)]);
  assert.deepEqual(new Set(read.sessions[day(80)].subagents), new Set(["ses_quietChild", "ses_pageChild"]));
  const page = cursor => call("GET", "kuvo/sessions/page?" +
    new URLSearchParams({ project: folder, ...(cursor ? { cursor } : {}) }));
  assert.equal((await call("GET", "kuvo/sessions/page")).status, 400);
  assert.equal((await page("s7.zz")).status, 400);
  assert.equal((await page()).json.sessions.length, 6);
  let more = project.more;
  for (const [count, next] of [[16, 20], [36, 40], [76, 4], [80, null]]) {
    const response = await page(more.cursor);
    assert.equal(response.status, 200, response.text);
    assert.equal(response.json.project, folder);
    assert.equal(response.json.sessions[0], day(1));
    assert.equal(new Set(response.json.sessions).size, count);
    more = response.json.more;
    assert.equal(more?.count ?? null, next);
  }
  assert.equal((await call("POST", `kuvo/sessions/${day(1)}/stop`)).status, 200);
  await busy(day(30));
  const changed = await until(async () => {
    const response = await page(project.more.cursor);
    return response.json?.sessions?.[0] === day(30) && response.json;
  }, "The old project cursor did not follow the current running work.", 20000, 80);
  assert.equal(changed.sessions.length, 16);
  // (The one stopped was at work just now: it's the latest after the one at work.)
  assert.equal(changed.sessions[1], day(1));
});

test("a stopped queue replays its send and protects an undone message from an old removal", { timeout: 45000 }, async t => {
  const id = "ses_undo";
  const { here } = await onAgents(t, "engine-undo", [[id, { title: "Paused" }]], { start: false });
  const first = here.start();
  let resident = await first.ready();
  const at = "kuvo/sessions/" + id;
  const call = (method, route, body) => request(resident, method, route, body, desktop);
  assert.equal((await call("POST", at + "/stop")).status, 200);
  const message = { id: "msg_undo", words: "Keep me", delivery: "queue" };
  const send = await call("POST", at + "/send", message);
  assert.equal(send.status, 200);
  assert.deepEqual(send.json, { waits: true });
  await first.stop();
  resident = await here.start().ready();
  const replay = await call("POST", at + "/send", message);
  assert.equal(replay.status, 200);
  assert.deepEqual(replay.json, send.json);
  const remove = at + "/queue/msg_undo?receipt=msg_ticket";
  const removed = await call("DELETE", remove);
  assert.equal(removed.status, 200);
  const undo = await call("POST", at + "/queue/add", { ...removed.json.removed, kept: true });
  assert.equal(undo.status, 200, undo.text);
  assert.equal(undo.json.waits, true);
  assert.equal((await call("DELETE", remove)).status, 404);
  const queue = await call("GET", at + "/queue");
  assert.equal(queue.status, 200);
  assert.deepEqual(queue.json.waiting.map(row => [row.id, row.text]), [[message.id, message.words]]);
  assert.deepEqual(here.agents.prompts(), []);
});

test("Undo restores a message between its neighbors in the agent's line when the queue is paused", { timeout: 60000 }, async t => {
  const session = "ses_undoOrder";
  const { here, record } = await busyOnAgents(t, "queue-undo-order", session);
  const route = `kuvo/sessions/${session}/queue`;
  const call = (method, at, body) => request(record, method, at, body, desktop);
  for (const id of ["msg_a", "msg_b", "msg_c"]) assert.equal((await call("POST", `kuvo/sessions/${session}/send`, { id, words: id, delivery: "queue" })).status, 200);
  assert.equal((await call("POST", route + "/hold")).json.paused, true);
  const { json: { removed } } = await call("DELETE", route + "/msg_b?receipt=msg_undoMiddle");
  assert.equal(removed.before, "msg_c");
  const undo = await call("POST", route + "/add", { ...removed, kept: true });
  assert.equal(undo.json.waits, true, undo.text);
  assert.deepEqual(undo.json.held, ["msg_a", "msg_b"]);
  const items = await queueItems(record, session);
  assert.deepEqual(items.map(({ id, on }) => [id, on]), [["msg_a", "engine"], ["msg_b", "box"], ["msg_c", "engine"]]);
  assert.equal((await call("POST", route + "/resume")).status, 200);
  assert.equal((await call("POST", `kuvo/sessions/${session}/stop`)).status, 200);
  assert.equal((await call("POST", route + "/resume")).status, 200);
  await until(() => here.agents.prompts().length === 4, () => "Not all of them went: " + JSON.stringify(here.agents.prompts()), 30000);
  assertPrompts(here.agents.prompts(), ["Keep busy", "msg_a", "msg_b", "msg_c"]);
});

test("Undo keeps a held draft first with its full text, author and display words", { timeout: 60000 }, async t => {
  const session = "ses_undoFirstHeld";
  const { here, record } = await busyOnAgents(t, "undo-first-held", session);
  const id = "msg_mine";
  const words = "The build is green.";
  const text = "[Message from Ada · ses_ada] (To answer, use send_message to ses_ada.)\n\n" + words;
  const base = `kuvo/sessions/${session}`;
  const route = base + "/queue";
  const call = (method, at, body) => request(record, method, at, body, desktop);
  assert.equal((await call("POST", base + "/send", { id, text, delivery: "queue" })).status, 200);
  assert.equal((await call("POST", base + "/send", { id: "msg_later", words: "Later.", delivery: "queue" })).status, 200);
  assert.deepEqual((await call("POST", base + "/stop")).json, { paused: true, held: [] });
  const taken = await call("DELETE", route + "/" + id + "?receipt=msg_undoHeld");
  assert.equal(taken.status, 200, taken.text);
  const { removed } = taken.json;
  assert.deepEqual([removed.id, removed.before, removed.text, removed.from], [id, "msg_later", text, "Ada"]);
  const back = await call("POST", route + "/add", { ...removed, words, kept: true });
  assert.equal(back.status, 200, back.text);
  assert.deepEqual(back.json.held, [id]);
  assert.deepEqual(back.json.waiting.map(row => [row.id, row.text, row.from]), [[id, words, "Ada"]]);
  assert.equal((await call("POST", route + "/resume")).status, 200);
  await until(() => here.agents.prompts().length === 3, () => "Not both went: " + JSON.stringify(here.agents.prompts()), 30000);
  assertPrompts(here.agents.prompts().map(withoutPersonLine), ["Keep busy", text, "Later."]);
});

test("a message removed while on its way can be taken back when it arrives", { timeout: 45000 }, async t => {
  const id = "ses_arriving";
  const { here, record: resident } = await onAgents(t, "engine-arriving", [[id, { title: "Arriving" }]]);
  const at = "kuvo/sessions/" + id;
  assert.equal((await request(resident, "POST", at + "/stop", undefined, desktop)).status, 200);
  const route = at + "/queue/msg_arriving?arriving=1";
  // Asked before it's here, the removal waits for it (a bounded while) and takes it out as it
  // arrives, in the same request (fc005af3e, #5196).
  const removal = request(resident, "DELETE", route, undefined, desktop, 30000);
  const queues = path.join(here.home, "run", "queues.json");
  await until(() => fs.existsSync(queues) && readJSON(queues)[id]?.arriving?.msg_arriving, "The removal never marked it as on its way.");
  const send = await request(resident, "POST", at + "/send", { id: "msg_arriving", words: "Keep it here first" }, desktop);
  assert.equal(send.status, 200);
  assert.deepEqual(send.json, { waits: true });
  const after = await removal;
  assert.equal(after.status, 200, after.text);
  assert.equal(after.json.removed.words, "Keep it here first");
  assert.deepEqual(here.agents.prompts(), []);
});

// (Pages only: a coding agent's conversation has no route for one message, and the app reads none.)
test("assistant tool steps carry the same words on message pages", { timeout: 45000 }, async t => {
  const session = "ses_toolWords";
  const { here } = await onAgents(t, "conversation-tool-words", [], { start: false });
  const fixture = JSON.parse(fs.readFileSync(new URL("../../box/test/fixtures/message-words.json", import.meta.url)));
  write(path.join(here.home, "box", "opencode.json"), JSON.stringify({ mcp: { servers: Object.fromEntries(
    [...fixture.servers, "my-server-two"].map(id => [id, {}]),
  ) } }));
  // (A step still running when its turn ended is one cut short on an agent: only finished steps here.)
  const settled = entry => !entry.message.content.some(part => part.type === "tool" && ["running", "pending"].includes(part.state?.status));
  const cases = fixture.cases.filter(entry => entry.message.type === "assistant" && settled(entry)).map((entry, index) => {
    const id = `msg_words${index}`;
    // (The native box types every finished Kuvo send; one saved without a result reads as sent.)
    const sent = step => ["kuvo_send_message", "kuvo-browser_send_message"].includes(step.name) && step.state?.status === "completed"
      ? { ...step, sendResult: { outcome: "sent", target: step.state.input.to, words: "Sent." } } : step;
    return { ...entry, message: { ...entry.message, id }, read: { ...entry.read, id, ...(entry.read.content && { content: entry.read.content.map(sent) }) } };
  });
  const call = (name, input) => ({ type: "tool", name, state: { status: "completed", input } });
  const extra = [call("my-server-two_getIssue", {}), call("kuvo-browser_some_new_tool", {}),
    call("kuvo-browser_read_conversation", { of: "Mira" }), call("kuvo-browser_queue_add", { title: "Fix the sign-in" }),
    call("kuvo-browser_vault_run", {}), call("kuvo-browser_sandbox_ask", {}), call("atlassian_list_issues", {})];
  const expected = [
    ["My server two · Get issue", "My server two · Get issue"], ["Some new tool", "Some new tool"],
    ["Read Mira’s conversation", "Reading Mira’s conversation"],
    ["Added “Fix the sign-in” to the Work Queue", "Adding “Fix the sign-in” to the Work Queue"],
    ["Ran a command with vault values", "Running a command with vault values"],
    ["Asked to run a command", "Asking to run a command"],
    ["Jira and Confluence · List issues", "Jira and Confluence · List issues"],
  ];
  const stop = { ...call("functions.TaskStop", {}), state: { status: "completed", input: {}, metadata: { task_type: "local_agent" } } };
  extra.push(stop);
  expected.push(["Stopped a subagent", "Stopping a subagent"]);
  cases.push({ name: "tool catalogs and the longest configured prefix", message: { type: "assistant", id: "msg_extra", content: extra },
    read: { type: "assistant", id: "msg_extra", content: extra.map((step, index) => ({ ...step, title: expected[index][0], doing: expected[index][1] })) } });
  const failures = [
    ["edit", { error: { type: "tool", message: "The tool use was rejected." } }, "Edited 1 file", "declined", "The tool use was rejected."],
    ["shell", { error: { type: "aborted", message: "Not running." } }, "Ran 1 command", "stopped", "Not running."],
    ["read", { error: "Tool error: <tool_use_error>File does not exist. /tmp/a</tool_use_error>" }, "Read 1 file", "not found", "File does not exist. /tmp/a"],
    ["shell", { error: { message: "Exit code 1\nnpm ERR! missing script: lint" } }, "Ran 1 command", "exit code 1", "Exit code 1\nnpm ERR! missing script: lint"],
    ["grep", { error: "Error: ripgrep failed to start" }, "Searched once", "failed", "ripgrep failed to start"],
    ["shell", { content: [{ type: "text", text: "Permission denied: /tmp/a" }] }, "Ran 1 command", "blocked", "Permission denied: /tmp/a"],
    ["webfetch", {}, "Read 1 web page", "failed", "It failed without saying why."],
  ];
  const failed = failures.map(([name, state]) => ({ type: "tool", name, state: { status: "failed", ...state } }));
  cases.push({ name: "failure reasons and the original step", message: { type: "assistant", id: "msg_failed", content: failed },
    read: { type: "assistant", id: "msg_failed", content: failed.map((step, index) => {
      const [, , said, reason, error] = failures[index];
      return { ...step, failure: { line: `${said} · ${reason}`, reason, error } };
    }) } });
  // (A coding agent's conversation, its rows as the agents keep them: with their model, and finished.)
  const model = { agent: "build", model: { providerID: "antigravity", id: "acp-test" }, time: { created: 1, completed: 1 } };
  here.agents.seed(session, { directory: here.home });
  write(path.join(here.home, "agents/sessions", session, "messages.json"), JSON.stringify([
    ...cases.map(entry => ({ ...model, ...entry.message, content: entry.message.content.map((part, at) => part.type === "tool" && !part.id ? { id: `added_${at}`, ...part } : part) })), { id: "msg_wordsIdle", type: "idle", outcome: "succeeded", time: { created: 2 } },
  ]));
  const record = await here.start().ready();
  const route = `kuvo/agents/api/session/${session}/message`;
  const page = await request(record, "GET", route + "?order=asc", undefined, desktop);
  assert.equal(page.status, 200, page.text);
  // (The tool parts' IDs the agents need aside, as the engine's rows had none. And the page's
  // groups of steps (#5615, f26daf58c): those are the page's, tested with the box's turn words,
  // not each step's own words this case is about.)
  const ungrouped = row => {
    if (!row.metadata?.kuvo?.stepGroups) return row;
    const { stepGroups, ...kuvo } = row.metadata.kuvo;
    const { kuvo: _, ...metadata } = row.metadata;
    const { metadata: __, ...rest } = row;
    const kept = Object.keys(kuvo).length ? { ...metadata, kuvo } : metadata;
    return Object.keys(kept).length ? { ...rest, metadata: kept } : rest;
  };
  const strip = row => { const { agent, model: used, time, ...rest } = ungrouped(row); return { ...rest, content: rest.content?.map(part => { if (!part.id?.startsWith("added_")) return part; const { id, ...step } = part; return step; }) }; };
  for (const [index, entry] of cases.entries()) {
    assert.deepEqual(strip(page.json.data[index]), entry.read, entry.name);
  }
});

test("a conversation's summary is titled on its message page", { timeout: 45000 }, async t => {
  const session = "ses_summary";
  const { here } = await onAgents(t, "engine-summary", [], { start: false });
  here.agents.seed(session, { messages: [
    { id: "msg_summary", type: "compaction", status: "completed", text: "Earlier steps" },
    { id: "msg_text", type: "user", text: "Continue" },
    { id: "msg_done", type: "idle", outcome: "succeeded" },
  ] });
  const resident = await here.start().ready();
  const page = await request(resident, "GET", `kuvo/agents/api/session/${session}/message?order=asc`, undefined, desktop);
  assert.equal(page.status, 200, page.text);
  const [summary, said] = page.json.data;
  assert.equal(summary.title, "Conversation summarized");
  assert.deepEqual([said.id, said.text], ["msg_text", "Continue"]);
});

// (A released 0.7 Mac's raw prompt with inline attachments is agents-opencode's: on the pinned
// OpenCode, the one server both boxes pass it on to.)
test("files attached to a conversation stay as long as it does", { timeout: 45000 }, async t => {
  const session = "ses_now";
  const { here } = await onAgents(t, "agent-attachments-stay", [session, "ses_old", "ses_archived"], { start: false });
  here.agents.seed("ses_archived", { metadata: { "kuvo.archived": true } });
  const attachments = path.join(here.home, "attachments");
  const old = new Date(Date.now() - 400 * 86400000);
  const shared = "a".repeat(64);
  const kept = ["loose", shared, "ses_old", "ses_archived", "ses_old/copies"].map(folder => path.join(attachments, folder, "notes.txt"));
  const gone = [path.join(attachments, "ses_deleted", "notes.txt"), path.join(attachments, ".sweep-cut", "ses_before", "notes.txt")];
  for (const file of [...kept, ...gone]) {
    write(file, "stored");
    fs.utimesSync(file, old, old);
    fs.utimesSync(path.dirname(file), old, old);
  }
  const record = await here.start().ready();
  await until(() => gone.every(file => !fs.existsSync(path.dirname(file))), "a deleted conversation's files to go");
  assert.deepEqual(kept.filter(file => !fs.existsSync(file)), []);

  const deleted = await request(record, "DELETE", "kuvo/sessions/ses_old", undefined, desktop);
  assert.ok(deleted.status < 300, deleted.text);
  await until(() => !fs.existsSync(path.join(attachments, "ses_old")), "its files to go with it");
  const sent = await request(record, "POST", `kuvo/sessions/${session}/send`, {
    id: "msg_files", words: "Keep this.", files: [{ name: "notes.txt", uri: "data:text/plain;base64,eA==" }],
  }, desktop);
  assert.equal(sent.status, 200, sent.text);
  assert.deepEqual(kept.filter(file => !fs.existsSync(file) && !file.includes("ses_old")), []);
  assert.ok(fs.readdirSync(path.join(attachments, session), { recursive: true }).some(file => path.basename(file) === "notes.txt"));
});

for (const takes of [true, false]) {
  test(`a picture goes to an agent that ${takes ? "takes pictures as a picture" : "doesn't take them as its path"}`, { timeout: 45000 }, async t => {
    const session = "ses_picture";
    const { here } = await onAgents(t, "agent-pictures", [session], { start: false });
    if (takes) here.agents.can({ promptCapabilities: { image: true } });
    const record = await here.start().ready();
    const sent = await request(record, "POST", `kuvo/sessions/${session}/send`, {
      id: "msg_picture", words: "What's this?", files: [{ name: "shot.png", uri: "data:image/png;base64,cG5n" }],
    }, desktop);
    assert.equal(sent.status, 200, sent.text);
    const [prompt] = await until(() => here.agents.sent("session/prompt").length && here.agents.sent("session/prompt"), "It never reached the agent.", 20000);
    const parts = prompt.params.prompt;
    const pictures = parts.filter(part => part.type === "image");
    const words = parts.filter(part => part.type === "text").map(part => part.text).join("\n");
    const saved = words.split("\n").map(line => line.replace(/^- /, "")).find(line => line.endsWith(path.sep + "shot.png"));
    if (takes) {
      assert.deepEqual(pictures.map(part => [part.mimeType, part.data]), [["image/png", "cG5n"]]);
    } else {
      assert.deepEqual(pictures, [], JSON.stringify(parts));
      assert.ok(saved, words);
      assert.equal(fs.readFileSync(saved, "utf8"), "png");
      // (Its note says to open the file, not that what's in it came with the message.)
      assert.match(words, /Open these attached files with your tools if you need them:/, words);
      assert.doesNotMatch(words, /in this message already/, words);
    }
  });
}

// (A picture goes to an agent as one, even one that didn't say it takes pictures.)
test("a send keeps what the user wrote and the parts that went with it", { timeout: 60000 }, async t => {
  const id = "ses_sendParts";
  const others = [...new Set(vectors.compose.map(row => row.excluding).filter(Boolean))];
  const { here, record } = await onAgents(t, "engine-parts", [id, ...others]);
  for (const [index, row] of vectors.compose.entries()) {
    const session = row.excluding ?? id;
    const given = { ...row.fields, id: "msg_parts" + index, delivery: "queue" };
    const included = row.kept?.included ?? [];
    const paths = row.kept?.paths ?? [];
    const attachments = [...included, ...paths];
    if (attachments.length) {
      given.files = attachments.map(kept => {
        const name = path.posix.basename(kept);
        const mime = { ".png": "image/png", ".jpg": "image/jpeg", ".zip": "application/zip" }[path.extname(name)];
        return { name, uri: `data:${mime};base64,${Buffer.from("fixture " + name).toString("base64")}` };
      });
    }
    write(path.join(here.home, "run", "agents.json"), JSON.stringify({ machine: row.here ?? null, agents: vectors.agents }));
    const response = await request(record, "POST", "kuvo/sessions/" + session + "/send", given, row.phone ? {} : desktop);
    assert.equal(response.status, 200, row.about + ": " + response.text);
    const stored = await until(async () => (await here.agents.rows(record, session)).find(message => message.id === given.id),
      () => "It never reached its conversation: " + row.about, 20000, 50);
    const renamed = new Map();
    if (attachments.length) {
      const folder = path.join(here.home, "attachments", session);
      assert.ok(fs.existsSync(folder), row.about);
      for (const child of fs.readdirSync(folder)) {
        const file = path.join(folder, child);
        if (!fs.statSync(file).isDirectory()) continue;
        for (const name of fs.readdirSync(file)) {
          const kept = attachments.find(which => path.posix.basename(which) === name);
          if (kept && fs.readFileSync(path.join(file, name), "utf8") === "fixture " + name) renamed.set(kept, path.join(file, name));
        }
      }
      assert.equal(renamed.size, attachments.length, row.about);
    }
    const move = text => [...renamed].reduce((next, [from, to]) => next.replaceAll(from, to), text);
    const parts = structuredClone(row.parts);
    if (parts.paths) parts.paths = parts.paths.map(move);
    assert.deepEqual(stored.metadata.kuvo.parts, parts, row.about);
  }
});

test("the line shows a reordered queue and its selected message goes first without cutting off work", { timeout: 60000 }, async t => {
  const id = "ses_reorder";
  // The resident waits for this prompt to end naturally before passing the selected message to Antigravity.
  const { here } = await onAgents(t, "engine-reorder", [[id, { title: "Reorder" }]], { start: false });
  here.agents.script("Keep busy", [said("Working"), { until: "busy-done" }, said("Finished naturally")]);
  const record = await here.start().ready();
  assert.equal((await request(record, "POST", `kuvo/sessions/${id}/send`, { id: "msg_keepBusy", words: "Keep busy", delivery: "steer" }, desktop)).status, 200);
  await until(() => here.agents.prompts().length === 1, "Its turn never started.", 20000);
  const at = "kuvo/sessions/" + id;
  const call = (method, route, body) => request(record, method, route, body, desktop);
  for (const item of ["msg_A", "msg_B", "msg_C"]) assert.equal((await call("POST", at + "/send", { id: item, words: item, delivery: "queue" })).status, 200);
  const watch = Buffer.from(JSON.stringify({ queue: at + "/queue/events" })).toString("base64url");
  const line = await openLine(record, "?watch=" + watch, undefined, desktop);
  try {
    const frames = line.frames();
    const nextItems = async () => {
      for (;;) {
        const { done, value } = await frames.next();
        assert.ok(!done, "the queue line closed");
        if (value.d?.items) return value.d.items.map(item => item.id);
      }
    };
    assert.deepEqual(await nextItems(), ["msg_A", "msg_B", "msg_C"]);
    const reorder = await call("POST", at + "/queue/reorder", { item: "msg_C", anchor: "msg_A", before: true });
    assert.equal(reorder.status, 200);
    assert.deepEqual(reorder.json.items.map(item => item.id), ["msg_C", "msg_A", "msg_B"]);
    assert.deepEqual(await nextItems(), ["msg_C", "msg_A", "msg_B"]);
    assert.equal((await call("POST", at + "/queue/hold")).json.paused, true);
    const letter = { id: "msg_followUp", from: "Ada", words: "The build is green.", text: "[Letter] The build is green.", kept: true };
    assert.equal((await call("POST", at + "/queue/add", letter)).json.waits, true);
    const now = await call("POST", at + "/queue/msg_C/now");
    assert.equal(now.status, 200, now.text);
    assert.equal(now.json.paused, false);
    assert.deepEqual(now.json.waiting.map(row => [row.id, row.from, row.text]), [[letter.id, "Ada", letter.words]]);
    assertPrompts(here.agents.prompts(), ["Keep busy"]);
    assert.equal(here.agents.sent("session/cancel").length, 0);
    here.agents.go("busy-done");
    await until(() => here.agents.prompts().includes("msg_C"), "Send Now never reached the agent.", 20000);
    assert.equal(here.agents.sent("session/cancel").length, 0);
    assert.equal(here.agents.prompts()[1], "msg_C");
    assert.equal((await call("POST", at + "/queue/msg_missing/now")).status, 404);
  } finally {
    line.close();
  }
});

test("a removal requested before a send reaches a busy conversation holds that message", { timeout: 45000 }, async t => {
  const id = "ses_busyArrival";
  const { here, record } = await busyOnAgents(t, "engine-arrival-busy", id, { title: "Busy" });
  const route = "kuvo/sessions/" + id;
  const remove = route + "/queue/msg_onTheWay?arriving=1";
  // (Asked before it's here: it waits for it and takes it out as it arrives (fc005af3e, #5196).)
  const removal = request(record, "DELETE", remove, undefined, desktop, 30000);
  const queues = path.join(here.home, "run", "queues.json");
  await until(() => fs.existsSync(queues) && readJSON(queues)[id]?.arriving?.msg_onTheWay, "The removal never marked it as on its way.");
  const send = await request(record, "POST", route + "/send", { id: "msg_onTheWay", words: "Change this", delivery: "queue" }, desktop);
  assert.equal(send.status, 200);
  const removed = await removal;
  assert.equal(removed.status, 200, removed.text);
  assert.equal(removed.json.removed.words, "Change this");
  assert.deepEqual(await queueItems(record, id), []);
  assertPrompts(here.agents.prompts(), ["Keep busy"]);
  assert.deepEqual(here.agents.sent("session/cancel"), []);
});

test("opening a conversation reads it where it lives, a coding agent's", { timeout: 60000 }, async t => {
  // (Every conversation here is a coding agent's: there's no engine to read one on.)
  const agent = "ses_agentRead";
  const { here } = await onAgents(t, "engine-session-read", [agent], { start: false });
  here.agents.script("Say hi", [said("Hi.")]);
  const record = await here.start().ready();
  const mark = id => request(record, "POST", `kuvo/sessions/${id}/read`, {}, desktop);
  assert.equal((await mark("ses_nowhere")).status, 404);
  // A coding agent's conversation, read where it ended, on every client.
  const facts = async () => (await request(record, "GET", "kuvo/sessions/list", undefined, desktop)).json.sessions[agent];
  assert.equal((await request(record, "POST", `kuvo/sessions/${agent}/send`, { id: "msg_sayHi", words: "Say hi", delivery: "steer" }, desktop)).status, 200);
  await until(async () => (await facts())?.unread !== undefined, "its turn to end unread", 20000, 100);
  assert.deepEqual((await mark(agent)).json, { read: true });
  await until(async () => (await facts())?.unread === undefined, "it to be read", 20000, 100);
  assert.deepEqual((await mark(agent)).json, { read: false });
});

test("seeing a bot whose conversation is a coding agent's reads that conversation", { timeout: 60000 }, async t => {
  const [bot, id] = ["bot_reader", "ses_botRead"];
  const { here } = await onAgents(t, "engine-bot-seen", [], { start: false });
  const directory = path.join(here.home, "bots", bot);
  here.agents.seed(id, { directory });
  write(path.join(directory, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Reader" }));
  write(path.join(directory, "session"), id);
  here.agents.script("Say hi", [said("Hi.")]);
  const record = await here.start().ready();
  const facts = async () => (await request(record, "GET", "kuvo/sessions/list", undefined, desktop)).json.sessions[id];
  assert.equal((await request(record, "POST", `kuvo/sessions/${id}/send`, { id: "msg_sayHi", words: "Say hi", delivery: "steer" }, desktop)).status, 200);
  await until(async () => (await facts())?.unread !== undefined, "its turn to end unread", 20000, 100);
  const seen = await request(record, "POST", `kuvo/bots/${bot}/seen`, {}, desktop);
  assert.equal(seen.status, 200, seen.text);
  await until(async () => (await facts())?.unread === undefined, "its conversation to be read", 20000, 100);
});

test("a bot’s own wake-up turn with nothing for you is read for you as it ends", { timeout: 60000 }, async t => {
  // (On the coding agents: the bot's conversation is one of theirs, its turn begun by a wake-up.)
  const bot = "bot_waker", own = "ses_waker";
  const { here } = await onAgents(t, "engine-bot-wake-read", [], { start: false });
  const folder = path.join(here.home, "bots", bot);
  here.agents.seed(own, { directory: folder });
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Waker" }));
  write(path.join(folder, "session"), own);
  // (What it says to what came without you is for you only where it's marked so, or asks.)
  here.agents.script("Check the build", [said("All quiet.")]);
  here.agents.script("Say hi", [said("Hi.")]);
  const record = await here.start().ready();
  const facts = async () => (await request(record, "GET", "kuvo/sessions/list", undefined, desktop)).json.sessions[own];
  const ended = async count => (await here.agents.rows(record, own)).filter(row => row.type === "idle").length >= count;
  const woke = await request(record, "POST", `kuvo/agents/api/session/${own}/prompt`, { id: "msg_wake", text: "[Wake-up] Check the build." }, desktop);
  assert.equal(woke.status, 200, woke.text);
  await until(() => ended(1), "the wake-up turn to end", 20000, 100);
  await until(async () => { const now = await facts(); return now && now.unread === undefined; }, "the wake-up turn to be read for you", 20000, 100);
  // One that answers you stays new.
  assert.equal((await request(record, "POST", `kuvo/sessions/${own}/send`, { id: "msg_sayHi", words: "Say hi", delivery: "steer" }, desktop)).status, 200);
  await until(() => ended(2), "your turn to end", 20000, 100);
  await until(async () => (await facts())?.unread !== undefined, "your turn's answer to stay unread", 20000, 100);
});

test("a starter's letter after a usage reset starts work and the list is no longer blocked", {
  timeout: 60000,
}, async t => {
  const session = "ses_resetLetter", starter = "ses_resetStarter";
  const { here, record } = await onAgents(t, "queue-reset-letter", [
    [session, { metadata: { kuvo: { startedBy: starter } } }], starter,
  ]);
  // No messages need to wait for the reset watcher to clear the listed stop.
  here.agents.script("Limit", [said("Working"), { until: "reset-failure" },
    { error: { code: -32003, message: "Usage limit reached. Try again in 4s." } }]);
  const base = "kuvo/sessions/" + session;
  const send = (id, words, delivery) => request(record, "POST", base + "/send", { id, words, delivery }, desktop);
  const queue = async () => (await request(record, "GET", base + "/queue", undefined, desktop)).json;
  const letter = text => request(record, "POST", "kuvo/agent-tools",
    { name: "send_message", session: starter, arguments: { to: session, text, delivery: "now" } }, desktop);
  assert.equal((await send("msg_limit", "Limit", "steer")).status, 200);
  await until(() => here.agents.prompts().length === 1, "The first turn never started.");
  here.agents.go("reset-failure");
  const stopped = await until(async () => { const q = await queue(); return q.line && q; }, "The limit never stopped the queue.", 20000, 20);
  assert.match(stopped.line, /It resets at/);
  assert.doesNotMatch(stopped.line, /didn't say when/);
  await until(async () => (await request(record, "GET", "kuvo/sessions/list", undefined, desktop)).json?.sessions?.[session]?.blocked === "limit", "The session was never listed as limited.");
  // No messages were waiting before the reset: the next letter is the one that starts work.
  await until(async () => !(await queue()).paused, "The reset never released the queue.", 20000, 20);
  await until(async () => {
    const listed = await request(record, "GET", "kuvo/sessions/list", undefined, desktop);
    const row = listed.json?.sessions?.[session];
    return row && row.blocked !== "limit";
  }, "The list still says it is blocked by an expired limit.", 10000, 50);
  const answer = await letter("After the limit.");
  assert.equal(answer.status, 200, answer.text);
  await until(() => here.agents.prompts().some(p => p.includes("After the limit.")), "The starter's letter never arrived.");
  await until(async () => (await queue()).paused === false, "The queue stayed paused after the starter's letter.", 10000, 50);
});

test("durability: a committed queue revision wins over an interrupted compatibility copy", {
  timeout: 45000,
}, async t => {
  const session = "ses_queueRevision";
  const id = "msg_queueRevision";
  const { here } = await onAgents(t, "durable-queue-revision", [session], { start: false });
  const run = path.join(here.home, "run");
  write(path.join(run, "queues.json"), JSON.stringify({ [session]: {
    paused: true, held: [id], waiting: [{ id, text: "New", revision: 1, payloadRevision: 1, at: 1 }],
  } }));
  write(path.join(run, "waiting", id + ".json"), JSON.stringify({ id, text: "Old", delivery: "queue" }));
  write(path.join(run, "waiting", id + ".1.json"), JSON.stringify({ id, text: "New", delivery: "queue" }));
  const record = await here.start().ready();
  const base = `kuvo/sessions/${session}/queue/${id}`;
  const opened = await request(record, "GET", base + "/edit", undefined, desktop);
  assert.equal(opened.status, 200, opened.text);
  assert.equal(opened.json.revision, 1);
  // (It's held while its editor is open: Esc lets it go again before Send Now.)
  assert.equal((await request(record, "POST", base + "/edit/cancel", undefined, desktop)).status, 200);
  assert.equal((await request(record, "POST", base + "/now", undefined, desktop)).status, 200);
  await until(() => firstTold(here.agents.prompts()[0], "New"), "The committed revision did not go.", 15000);
  assert.equal(firstTold(here.agents.prompts()[0], "Old"), false);
});

test("durability: an uncertain native handoff is shown and only an explicit Send Now retries it", {
  timeout: 45000,
}, async t => {
  const session = "ses_uncertainSteer";
  const id = "msg_uncertainSteer";
  const { here } = await onAgents(t, "durable-uncertain-steer", [session], { start: false });
  write(path.join(here.home, "agents/sessions", session, "agent.json"), JSON.stringify({
    inbox: [{ id, text: "Unconfirmed", delivery: "steer", sendNow: true, steerReceipt: {
      provider: "antigravity", receipt: {thread:"", turn:"", message:id}, unconfirmed: true,
    } }],
  }));
  const record = await here.start().ready();
  const route = `kuvo/sessions/${session}/queue`;
  const items = await queueItems(record, session);
  assert.match(items.find(item => item.id === id)?.deliveryLine ?? "", /not confirmed/i);
  assert.deepEqual(here.agents.prompts(), []);
  const sent = await request(record, "POST", route + "/" + id + "/now", undefined, desktop);
  assert.equal(sent.status, 200, sent.text);
  await until(() => firstTold(here.agents.prompts()[0], "Unconfirmed"), "The explicit retry did not go.", 15000);
  assert.equal(here.agents.prompts().length, 1);
});

test("durability: a saved Send Now intent is taken after restart without another request", {
  timeout: 45000,
}, async t => {
  const session = "ses_savedNow";
  const id = "msg_savedNow";
  const { here } = await onAgents(t, "durable-send-now", [session], { start: false });
  write(path.join(here.home, "agents/sessions", session, "agent.json"), JSON.stringify({
    inbox: [{ id, text: "Send now", delivery: "steer", sendNow: true }],
  }));
  const record = await here.start().ready();
  await until(() => firstTold(here.agents.prompts()[0], "Send now"), "The saved intent did not go.", 15000);
  assert.equal((await userRows(here, record, session, 1)).filter(row => row.id === id).length, 1);
});

test("durability: the committed hold wins over the agent's stale selection marker after restart", {
  timeout: 45000,
}, async t => {
  const session = "ses_committedHold";
  const id = "msg_committedHold";
  const { here } = await onAgents(t, "durable-queue-hold", [session], { start: false });
  write(path.join(here.home, "run", "queues.json"), JSON.stringify({
    [session]: { paused: true, userPaused: true, held: [id] },
  }));
  write(path.join(here.home, "agents/sessions", session, "agent.json"), JSON.stringify({
    inbox: [{ id, text: "Hold me", delivery: "steer", held: true }],
  }));
  const record = await here.start().ready();
  const route = `kuvo/sessions/${session}/queue`;
  const items = await queueItems(record, session);
  assert.equal(items.find(item => item.id === id)?.held, true);
  assert.deepEqual(here.agents.prompts(), []);
  assert.equal((await request(record, "POST", route + "/" + id + "/now", undefined, desktop)).status, 200);
  await until(() => firstTold(here.agents.prompts()[0], "Hold me"), "The held item did not go on request.", 15000);
  assert.equal(here.agents.prompts().length, 1);
});

test("durability: a Send Now staged in the transcript but not handed to its adapter goes after restart", {
  timeout: 45000,
}, async t => {
  const session = "ses_stagedSend";
  const id = "msg_stagedSend";
  const text = "Staged before adapter";
  const { here } = await onAgents(t, "durable-staged-send", [[session, {
    messages: [{ id, type: "user", text }],
  }]], { start: false });
  write(path.join(here.home, "agents/sessions", session, "agent.json"), JSON.stringify({
    inbox: [{ id, text, delivery: "steer", sendNow: true, held: true, startState: "preparing" }],
  }));
  const record = await here.start().ready();
  await until(() => here.agents.prompts().some(prompt => prompt.includes(text)), "The staged send was mistaken for a delivered message.", 15000);
  assert.equal((await userRows(here, record, session, 1)).filter(row => row.id === id).length, 1);
});

test("durability: when a native steer already appears in the transcript its uncertain line retires", {
  timeout: 45000,
}, async t => {
  const session = "ses_settledSteer";
  const id = "msg_settledSteer";
  const text = "Already taken";
  const { here } = await onAgents(t, "durable-settled-steer", [[session, {
    messages: [{ id, type: "user", text }, {type:"idle", outcome:"succeeded"}],
  }]], { start: false });
  write(path.join(here.home, "agents/sessions", session, "agent.json"), JSON.stringify({
    inbox: [{ id, text, delivery: "steer", sendNow: true, steerReceipt: {
      provider:"antigravity", receipt:{thread:"",turn:"",message:id}, unconfirmed:true,
    } }],
  }));
  const record = await here.start().ready();
  await until(async () => !(await queueItems(record, session))?.some(item => item.id === id), "The recorded steer stayed unconfirmed.", 15000);
  assert.deepEqual(here.agents.prompts(), []);
});
