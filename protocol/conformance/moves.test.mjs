// Both residents read the same move journals and outcomes through the client routes.
import { saveRunning } from "./running-work.mjs";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";
import { boxBinary, firstTold, isolatedEnv, openLine, readJSON, request, scratch, until, withoutPersonLine, write } from "./adapter.mjs";
import { announcedBy, loadWire, mailBetween, wireFixture } from "./paired.mjs";
import { bench as conformanceBench, namedBeta, previousDebugBox } from "./bench.mjs";
import { announcedAgents, seedPeerSetup } from "./peer-fixture.mjs";
import { sessionOf } from "./engine.mjs";
import { scriptedCodex, seedCodexSession, standInCodex } from "./codex.mjs";
import { headers as agentHeaders, claudeEnvironment, seedSession as seedClaudeSession, askFirst, sessionAsks, answerSessionAsk } from "./claude.mjs";
import { parkedTimers } from "./idle-counter.mjs";
import { setWakes, wakesOf } from "./wakes.mjs";
import { breakMessages, holdMessages, savedLine, savedQueue, saveLine, saveQueue } from "./line.mjs";

test("the move driver parks when there are no transfer journals", { timeout: 30000 }, async t => {
  await parkedTimers(t, ["moves.round"], 3500);
});

const bench = t => conformanceBench(t, { orderedMessages: true });
// Current conversations live in the agents' portable store, not the retired engine.
const agentBench = t => conformanceBench(t, { agents: true });
const agentFolder = computer => path.join(computer.home, "agents/sessions");
const hasAgentSession = (computer, id) => fs.existsSync(path.join(agentFolder(computer), id, "session.json"));
const agentSessionIds = computer => fs.existsSync(agentFolder(computer))
  ? fs.readdirSync(agentFolder(computer)).filter(id => hasAgentSession(computer, id)) : [];
const agentUsers = async (computer, id) => (await computer.agents.rows(
  readJSON(path.join(computer.home, "run/serve.json")), id)).filter(row => row.type === "user");


test("a restarted computer shows the held copy and answers durable move receipts", { timeout: 45000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("move-receipts");
  const save = (name, value) => write(path.join(here.home, "run/moves", name + ".json"), JSON.stringify(value));
  const from = "source", to = "destination";
  const move = (id, role, stage, sessions) => ({
    id, kind: "chat", thing: sessions[0], name: "Conversation", from, to, role, stage, sessions,
  });
  const done = move("mov_done", "from", "finishing", ["ses_done"]);
  save("mov_done.outcome", { formatVersion: 1, ok: true, move: done, note: "The original is retired." });
  const held = move("mov_held", "to", "copying", ["ses_held", "ses_child"]);
  save("mov_held", { ...held, formatVersion: 0, peer: from, started: 1, complete: true, setUpAt: Date.now() });
  save("mov_failed.outcome", { ok: false, status: 409, message: "The copy stayed here." });
  save("moved", [{ session: "ses_gone", key: to, at: 1, formatVersion: 0 }]);

  const resident = await here.start().ready();
  const receipt = id => request(resident, "GET", "kuvo/moves/receipt?id=" + id);
  const unavailable = { message: "The move’s result isn’t available. Check where it is before trying again." };
  for (const id of ["mov_missing", held.id]) {
    const reply = await receipt(id);
    assert.equal(reply.status, 404);
    assert.deepEqual(reply.json, unavailable);
  }
  const failed = await receipt("mov_failed");
  assert.equal(failed.status, 200);
  assert.deepEqual(failed.json, { state: "failed", message: "The copy stayed here." });
  const completed = await receipt(done.id);
  assert.equal(completed.status, 200);
  assert.deepEqual(completed.json, {
    state: "done", message: "Moved to the other computer.", note: "The original is retired.",
    move: { ...done, place: "the other computer", progress: "Finishing the move to the other computer…" },
  });
  const listing = await request(resident, "GET", "kuvo/moves");
  assert.equal(listing.status, 200);
  assert.deepEqual(listing.json, {
    pendingComputers: [], away: held.sessions,
    moves: [{ ...held, place: "the other computer", progress: "Moving to this computer…" }],
  });
});

test("one of twenty moves ends and only its observer needs the change", { timeout: 90000 }, async t => {
  const { computer, relay } = await conformanceBench(t, { presenceEvents: true });
  const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
  const sender = await computer("Studio");
  const observer = await computer("Lab", previous ? boxBinary(previous) : undefined);
  const participant = await computer("Spare");
  const { main, spare } = seedPeerSetup(sender.home, relay.url, 1, 3);
  seedPeerSetup(observer.home, relay.url, 2, 3);
  seedPeerSetup(participant.home, relay.url, 3, 3);
  const journal = n => path.join(sender.home, "run/moves/mov_held" + n + ".json");
  const now = Date.now();
  for (let n = 0; n < 20; n++) {
    const sessions = Array.from({ length: 50 }, (_, s) =>
      "ses_" + createHash("sha256").update(n + "/" + s).digest("hex").slice(0, 24));
    write(journal(n), JSON.stringify({ formatVersion: 1, id: "mov_held" + n, kind: "chat",
      name: "Project " + n, thing: sessions[0], sessions, stage: "copying", started: now + n,
      role: "to", from: spare.key, to: main.key, peer: spare.key, complete: true, setUpAt: now }));
  }
  const frames = [];
  const run = sender.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
  createInterface({ input: run.child.stderr }).on("line", line => {
    const match = line.match(/^relay-frame moving (\d+)/);
    if (match) frames.push(Number(match[1]));
  });
  const [here, there, other] = await Promise.all([run.ready(), observer.start().ready(), participant.start().ready()]);
  const moves = async resident => (await request(resident, "GET", "kuvo/moves")).json;
  const seen = async () => (await moves(there)).elsewhere?.find(row => row.box === main.key)?.moves;
  await until(async () => (await seen())?.length === 20 && !(await moves(other)).pendingComputers?.length
    && !(await moves(here)).pendingComputers?.length, "waiting for all twenty moves", 30000);
  assert.equal((await moves(other)).elsewhere, undefined);
  frames.length = 0;
  fs.unlinkSync(journal(12));
  await until(async () => (await seen())?.length === 19, "Lab missed the end of the move", 30000);
  assert.ok(!(await seen()).some(row => row.id === "mov_held12"));
  assert.equal((await moves(other)).elsewhere, undefined);
  t.diagnostic("One move ended, frames (bytes) " + JSON.stringify(frames));
  if (!previous) {
    assert.equal(frames.length, 1);
    assert.ok(frames[0] < 600);
    // Discovery can change the sessions while the stage stays the same.
    frames.length = 0;
    const held = readJSON(journal(13));
    held.sessions[49] = "ses_discovered";
    write(journal(13), JSON.stringify(held));
    await until(async () => (await seen())?.some(row => row.sessions.includes("ses_discovered")),
      "Lab missed a new session during copying", 15000);
    assert.equal(frames.length, 1);
    assert.ok(frames[0] < 600);
  }
});

test("a third computer sees a move until the other computer announces it is over", { timeout: 45000 }, async t => {
  const { computer, relay } = await bench(t);
  const observer = await computer("observer");
  const sender = await computer("sender");
  const other = await computer("other-party");
  const { main, member, spare } = seedPeerSetup(sender.home, relay.url, 1, 3);
  const { save } = seedPeerSetup(observer.home, relay.url, 2, 3);
  save("run/peer-reach.json", { [spare.key]: Date.now() - 3600_000 });
  save("run/peer-reach-checked.json", { [spare.key]: Date.now() });
  seedPeerSetup(other.home, relay.url, 3, 3);
  const journal = path.join(sender.home, "run/moves/mov_shown.json");
  const movement = {
    id: "mov_shown", kind: "chat", thing: "ses_shown", name: "Shown", from: spare.key, to: main.key,
    role: "to", stage: "copying", sessions: ["ses_shown"], sent: 30000, size: 30000,
  };
  write(journal, JSON.stringify({ ...movement,
    formatVersion: 1, peer: spare.key, started: Date.now(), complete: true, setUpAt: Date.now(),
  }));
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  const held = [];
  const release = relay.intercept(from, to, packet => { held.push(packet); return true; });
  t.after(release);
  const sending = await sender.start().ready();
  await until(() => relay.has(from), "The computer with the first snapshot did not connect");
  const resident = await observer.start().ready();
  const listing = async record => {
    const answer = await request(record, "GET", "kuvo/moves");
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const pending = await listing(resident);
  assert.deepEqual(pending.pendingComputers.map(each => each.id), [main.key]);
  release();
  for (const packet of held) relay.replay(packet);
  const seen = await until(async () => (await listing(resident)).elsewhere, "The other computer did not announce the move", 18000);
  assert.deepEqual(seen, [{ box: main.key, moves: [{
    ...movement, place: spare.name, progress: "Moving to Studio…",
  }] }]);
  assert.equal((await listing(sending)).elsewhere, undefined);
  assert.deepEqual((await listing(resident)).away, []);
  assert.ok(!(await listing(resident)).pendingComputers?.some(computer => computer.id === main.key));

  const line = await openLine(resident, "", "kuvo/moves/events");
  t.after(() => line.close());
  assert.equal(line.status, 200);
  const updates = line.frames();
  assert.deepEqual((await updates.next()).value.elsewhere, seen);
  const otherJournal = path.join(other.home, "run/moves/mov_shown.json");
  write(otherJournal, JSON.stringify({ ...movement,
    role: "from", stage: "switching", step: "switch", formatVersion: 1, peer: main.key,
    started: Date.now(), switchSince: Date.now(),
  }));
  await other.start().ready();
  async function nextWhere(matches) {
    for (;;) {
      const { value, done } = await updates.next();
      assert.equal(done, false, "The move stream ended before announcing the change");
      if (matches(value.elsewhere ?? [])) return value;
    }
  }
  const both = await nextWhere(rows => rows.length === 2);
  assert.deepEqual(both.elsewhere.find(row => row.box === main.key), seen[0]);
  const departing = both.elsewhere.find(row => row.box === spare.key);
  assert.equal(departing.moves[0].id, movement.id);
  assert.equal(departing.moves[0].role, "from");
  fs.unlinkSync(journal);
  const remaining = await nextWhere(rows => rows.length === 1 && rows[0].box === spare.key);
  assert.deepEqual(remaining.elsewhere, [departing]);
  fs.unlinkSync(otherJournal);
  await nextWhere(rows => rows.length === 0);
  assert.equal((await listing(resident)).elsewhere, undefined);
});

test("an old departure still routes the conversation to its owner", { timeout: 45000 }, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("previous-owner");
  const { member, save } = seedPeerSetup(here.home, relay.url);
  const at = Date.now() - 3 * 86400000;
  save("run/moves/moved.json", [{ session: "ses_retired", key: member.key, at, formatVersion: 0 }]);
  save("run/peer-reach.json", { [member.key]: at });
  const resident = await here.start().ready();
  const answer = await request(resident, "GET", "kuvo/sessions/ses_retired/location");
  assert.equal(answer.status, 200, answer.text);
  assert.deepEqual(answer.json, { on: { id: member.key, name: member.name, away: true, actions: [] } });
  const listing = await request(resident, "GET", "kuvo/moves");
  assert.equal(listing.status, 200);
  assert.equal(listing.json.moved, undefined, "The old departure is no longer advertised");
});

test("a newer move announcement leads to the next computer until it expires", { timeout: 65000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("previous-owner"), there = await computer("newest-owner");
  const { main, member, spare, save } = seedPeerSetup(here.home, relay.url, 1, 3);
  seedPeerSetup(there.home, relay.url, 3, 3);
  const now = Date.now();
  const recent = "ses_recentHop", expired = "ses_expiredHop", local = "ses_localHop";
  save("run/moves/moved.json", [recent, expired].map(session => ({
    session, key: member.key, at: now - 60 * 60_000, formatVersion: 0,
  })));
  save("run/peer-agents.json", { [member.key]: { at: now, kind: member.kind, list: [], moved: [
    { session: recent, key: spare.key, at: now },
    { session: expired, key: spare.key, at: now - 3 * 86400000 },
    { session: local, key: spare.key, at: now },
  ] } });
  here.agents.seed(local, { title: "Trip plans", directory: path.join(here.home, "chats") });
  there.agents.seed(recent, { directory: path.join(there.home, "chats") });
  const source = here.start();
  const [resident, target] = await Promise.all([source.ready(), there.start().ready()]);
  const locate = id => request(resident, "GET", "kuvo/sessions/" + id + "/location");
  const own = await until(async () => {
    const result = await locate(local);
    return result.json?.place && result;
  }, "The resident did not list its own conversation");
  assert.equal(own.json.place, "agents", own.text);
  for (const [id, peer] of [[recent, spare], [expired, member]]) {
    const result = await locate(id);
    assert.equal(result.status, 200, result.text);
    assert.equal(result.json.on?.id, peer.key, result.text);
  }
  await until(async () => (await request(target, "GET", "kuvo/agents/api/session/" + recent)).status === 200 &&
    fs.existsSync(path.join(there.home, "run/peer-agents.json")) &&
    announcedAgents(there.home)[main.key]?.list.some(row => row.session === local),
  "The new owner did not learn the letter's sender");
  const letter = path.join(here.home, "run/outbox/sending/ltr_followSecondMove.json");
  write(letter, JSON.stringify({ from: local, to: recent, text: "What changed?", peer: member.key, wait: false, at: Date.now() }));
  const received = await until(async () => { const rows = await agentUsers(there, recent); return rows.length && rows; }, "The letter did not follow the newer announcement", 15000);
  assert.equal(received.length, 1);
  assert.match(received[0].text, /^\[Message from Trip plans · ses_localHop\][^\n]*\n\nWhat changed\?$/);

  const homes = path.join(here.home, "run/work/homes.json");
  await until(() => fs.existsSync(homes) && readJSON(homes)[recent]?.key === spare.key,
    "The source did not keep the later owner for future notes", 15000);
  await source.stop();
  await until(() => !relay.has(Buffer.from(main.address, "base64url")), "The source did not disconnect");
  // The transient announcement has aged out. A note can still follow the
  // address learned from it, even with an earlier departure on disk.
  save("run/peer-agents.json", {});
  const words = "The work is complete.";
  write(path.join(here.home, "run/outbox/sending/ltr_savedAnnouncedOwner.json"), JSON.stringify({
    to: recent, text: words, peer: member.key, wait: false, at: Date.now(),
    note: { from: "Its sessions", words, delivery: "queue" },
  }));
  await here.start().ready();
  await until(async () => (await agentUsers(there, recent)).some(prompt => prompt.text === words),
    "The saved note did not arrive on the learned computer after restart", 18000);
});

const mixed = process.env.KUVO_CONFORMANCE_MOVE_PEER;
const beta105 = namedBeta("KUVO_CONFORMANCE_BETA105_BOX_BIN", { debug: true });
const beta106 = namedBeta("KUVO_CONFORMANCE_BETA106_BOX_BIN", { debug: true });

/** A waiting message's file as its agent gets it: its bytes wait in a copy beside the queue. */
function carried({ inline, mime, ...file }) {
  return inline ? { ...file, uri: `data:${mime};base64,` + fs.readFileSync(fileURLToPath(file.uri)).toString("base64") } : file;
}

function testMail(t) {
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 }));
  return loadWire(path.join(root, "box"), isolatedEnv(root));
}

function cutMoveMail(relay, codec, source, destination, main, member) {
  const next = new Map();
  const held = new Set(["check", "checked", "offer", "ready", "part", "got", "working", "arrive", "arrived", "switch", "switched"]);
  const addresses = [main, member].map(peer => Buffer.from(peer.address, "base64url"));
  const directions = [mailBetween(relay, codec, source, destination), mailBetween(relay, codec, destination, source)];
  const remove = addresses.map((from, i) => relay.intercept(from, addresses[1 - i], packet => {
    const direction = directions[i];
    const move = direction.read(packet)?.move;
    if (!held.has(move?.op)) return false;
    // Other mail can get through while a step waits. A retry carries the
    // same move in the same direction with a fresh mail number.
    if (!next.has(move.op)) next.set(move.op, () => direction.send({ move }));
    return true;
  }));
  const ready = () => until(() => addresses.every(address => relay.has(address)), "Both computers did not reconnect to the relay", 12000);
  return {
    async resume() {
      for (const op of held) {
        await until(() => next.has(op), "The live transfer did not reach " + op, op === "arrive" ? 70000 : 20000);
        if (op === "switched") break;
        if (op === "got") {
          next.delete(op);
          // (The source sends it again after 20 seconds. The destination answers once it has set up
          // the hundred conversations that came, which takes it about as long.)
          await until(() => next.has(op), "The part sent again was never acknowledged", 70000);
        }
        held.delete(op);
        if (op === "arrive") next.delete("arrived");
        next.get(op)();
      }
    },
    async recoverSwitch(waitForOwner) {
      await ready();
      next.delete("switched");
      const reconnect = relay.disconnect(addresses[0]);
      try {
        await until(() => !relay.has(addresses[0]), "The source relay connection did not close");
      } finally {
        reconnect();
      }
      // The original acknowledgement stays lost. A new switch request from
      // the reconnecting source must recover it from the durable receipt.
      await ready();
      await waitForOwner();
      await until(() => next.has("switched"), "The restarted destination did not answer the retried switch");
      held.delete("switched");
      next.get("switched")();
    },
    close() { for (const cancel of remove) cancel(); },
  };
}

// The old engine command passthrough was removed; its held-conversation prompt and queue fence remains.
test("a held move fences agent prompt and queue writes after a restart", { timeout: 120000 }, async t => {
  const codex = await scriptedCodex();
  t.after(() => codex.close());
  const id = "ses_heldWrite";
  codex.seed(id);
  const pathToJournal = path.join(codex.home, "run/moves/mov_writeFence.json");
  const journal = { formatVersion: 1, id: "mov_writeFence", role: "to", stage: "copying", kind: "chat", thing: id,
    from: "other", to: "local", peer: "other", sessions: [id], started: Date.now(), safeSwitch: true,
    complete: true, setUpAt: Date.now(), lane: true };
  write(pathToJournal, JSON.stringify(journal));
  await codex.start();
  await codex.stop();
  const restarted = await codex.start();
  const prompt = codex.route(id) + "/prompt";
  const kuvo = "kuvo/sessions/" + id;
  const moving = "This record is held while its owner changes.";
  for (const [route, body] of [[prompt, { id: "msg_held", text: "Held" }],
    [kuvo + "/queue/resume", {}], [kuvo + "/send", { id: "msg_refused", words: "Do not write this while held." }]]) {
    const reply = await request(restarted, "POST", route, body, agentHeaders);
    assert.equal(reply.status, 409, `${route}: ${reply.text}`);
    assert.equal(reply.json.message, moving, route);
    assert.equal(reply.json.reason, "held", route);
  }
  assert.deepEqual(codex.sent("turn/start"), []);
  fs.unlinkSync(pathToJournal);
  const unheld = await request(restarted, "POST", prompt, { id: "msg_afterFence", text: "Released" }, agentHeaders);
  assert.equal(unheld.status, 200, unheld.text);
  const rows = await codex.idles(id);
  assert.equal(rows.find(row => row.type === "user")?.id, "msg_afterFence");
});

test("a moving or moved conversation fences session actions and live ask replies", { timeout: 45000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("action-fence");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  const chats = path.join(here.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  const moving = "ses_movingAction", gone = "ses_movedGone", stale = "ses_movedStale";
  here.agents.seed(moving, { title: "Moving chat", directory: chats, window: 1000000, permissions: askFirst });
  here.agents.seed(stale, { title: "Stale copy", directory: chats, window: 1000000, permissions: askFirst });
  here.agents.script("Ask to edit", [
    { update: { sessionUpdate: "tool_call", toolCallId: "t_edit", kind: "edit",
      title: "Edit note.txt", status: "pending", rawInput: { path: path.join(chats, "note.txt") } } },
    { ask: ["session/request_permission", { toolCall: { toolCallId: "t_edit" },
      options: [{ optionId: "yes", kind: "allow_once", name: "Allow" },
        { optionId: "no", kind: "reject_once", name: "No" }] }] },
  ]);
  const journal = path.join(here.home, "run/moves/mov_actionHold.json");
  write(journal, JSON.stringify({
    formatVersion: 1, id: "mov_actionHold", kind: "chat", thing: moving, name: "Moving chat",
    from: member.key, to: main.key, peer: member.key, role: "to", stage: "copying",
    sessions: [moving], started: Date.now(), safeSwitch: true, complete: true, setUpAt: Date.now(), lane: true,
  }));
  const movedPath = path.join(here.home, "run/moves/moved.json");
  write(movedPath, JSON.stringify([
    { formatVersion: 1, session: gone, key: member.key, at: Date.now() },
  ]));
  const resident = await here.start().ready();
  const heldNotice = "This record is held while its owner changes.";
  const menuHeld = "It’s moving to another computer. Try again once it’s there.";
  const elsewhere = { message: `This conversation is on ${member.name} now. Open it from your list to change it.`, computer: member.key };

  const originalMoving = readJSON(path.join(agentFolder(here), moving, "session.json"));
  const menu = await request(resident, "GET", `kuvo/sessions/${moving}/actions`);
  assert.equal(menu.status, 200, menu.text);
  assert.equal(menu.json.held, menuHeld);
  for (const [method, suffix, body] of [
    ["POST", "/pin", { pinned: true }],
    ["POST", "/archive", { archived: true }],
    ["POST", "/rename", { title: "Elsewhere" }],
    ["DELETE", "", undefined],
  ]) {
    const refused = await request(resident, method, `kuvo/sessions/${moving}${suffix}`, body);
    assert.equal(refused.status, 409, `${method} ${suffix}: ${refused.text}`);
    assert.equal(refused.json.message, heldNotice);
  }
  assert.deepEqual(readJSON(path.join(agentFolder(here), moving, "session.json")), originalMoving);

  for (const [method, suffix, body] of [
    ["GET", "/actions", undefined],
    ["POST", "/archive", { archived: true }],
    ["DELETE", "", undefined],
  ]) {
    const redirected = await request(resident, method, `kuvo/sessions/${gone}${suffix}`, body);
    assert.equal(redirected.status, 409, `${method} ${suffix}: ${redirected.text}`);
    assert.deepEqual(redirected.json, elsewhere);
  }

  // A live permission answer must stop once the conversation moves away, and
  // session actions redirect even when a stale local copy remains on disk.
  const asked = await request(resident, "POST", `kuvo/agents/api/session/${stale}/prompt`,
    { id: "msg_movedAsk", text: "Ask to edit" }, agentHeaders);
  assert.equal(asked.status, 200, asked.text);
  const card = await until(async () => (await sessionAsks(resident, stale)).find(row => row.kind === "permission"),
    "The agent never asked to edit");
  const originalStale = readJSON(path.join(agentFolder(here), stale, "session.json"));
  write(movedPath, JSON.stringify([
    { formatVersion: 1, session: gone, key: member.key, at: Date.now() },
    { formatVersion: 1, session: stale, key: member.key, at: Date.now() },
  ]));
  const askReply = await request(resident, "POST", `kuvo/sessions/${stale}/asks/${encodeURIComponent(card.id)}`, { answer: "once" }, { "x-kuvo-from": "app" });
  assert.equal(askReply.status, 409, askReply.text);
  assert.equal(here.agents.heard().filter(line => line.answer).length, 0);

  for (const [method, suffix, body] of [
    ["POST", "/archive", { archived: true }],
    ["DELETE", "", undefined],
  ]) {
    const redirected = await request(resident, method, `kuvo/sessions/${stale}${suffix}`, body);
    assert.equal(redirected.status, 409, `${method} ${suffix}: ${redirected.text}`);
    assert.deepEqual(redirected.json, elsewhere);
  }
  assert.deepEqual(readJSON(path.join(agentFolder(here), stale, "session.json")), originalStale);
});

const binary = boxBinary();

function receiptPeer(t, relay, observer, seed, { sealOneWay, openOneWay, readFrame, frame, Frame }) {
  const wire = relay.device(Buffer.alloc(32, 50 + seed));
  t.after(() => wire.leave());
  const address = Buffer.from(observer.address, "base64url"), key = Buffer.from(observer.key, "base64url");
  const secret = Buffer.alloc(32, seed);
  return {
    async receive() {
      const packet = readFrame((await wire.next(12000)).subarray(17));
      return packet?.kind === Frame.mail && JSON.parse(openOneWay(packet.body, secret, key).payload);
    },
    send(workQueue, agents) {
      const bytes = Buffer.from(JSON.stringify({ at: Date.now(), workQueue, agents }));
      wire.send(address, frame(Frame.mail, 0, sealOneWay(bytes, secret, key).message));
    },
  };
}

test("a signed replacement without a removal record leaves the setup available", {timeout: 30000}, async t => {
  const { computer, relay } = await bench(t);
  const box = await computer("replacement-without-removal", undefined, folder => ({
    CODEX_HOME: path.join(folder, "codex"),
    CLAUDE_CONFIG_DIR: path.join(folder, "claude"), KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off",
  }));
  const retired = Buffer.alloc(32, 44).toString("base64url");
  const { main, spare } = seedPeerSetup(box.home, relay.url, 1, 3, retired);
  seedPeerSetup(box.home, relay.url, 1, 3, retired, {
    ownershipRecovery: { sequence: 1, value: {
      [`replacement:${retired}`]: { source: `b_${Buffer.alloc(16, 2).toString("base64url")}`, computer: spare.key }
    } },
  });
  const seeded = readJSON(path.join(box.home, "run/link.json"));
  assert.equal(seeded.shared.membershipAndAccess.value.removals, undefined);
  const resident = await box.start().ready();
  const setup = await request(resident, "GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  assert.equal(setup.json.setup, seeded.setup.id);
  assert.equal(setup.json.you.key, main.key);
});

test("a moved conversation's authoritative absence retires cached pages in reply order", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await bench(t);
  const observer = await computer("owner-read-observer");
  const { main, member, save } = seedPeerSetup(observer.home, relay.url);
  const session = "ses_ownerPages";
  save("run/moves/moved.json", [{ session, key: member.key, at: Date.now(), formatVersion: 0 }]);
  save("run/peer-agents.json", { [member.key]: {
    at: Date.now(), list: [], features: ["data.ownership", "work-queue.forward.memory"], heard: Date.now(),
  } });
  const peer = receiptPeer(t, relay, main, 2, await testMail(t));
  const child = observer.start();
  let resident = await child.ready();
  await until(async () => (await peer.receive())?.agents, "The member did not see the observer");
  const route = `kuvo/data/owner?kind=conversations&id=${session}&computer=${member.key}`;
  const begin = async (offset = "") => {
    const path = route + (offset ? `&offset=${offset}` : "");
    const answer = request(resident, "GET", path, undefined, { "x-kuvo-from": "app" });
    const sent = await Promise.race([
      until(async () => {
        const queue = (await peer.receive())?.workQueue;
        return queue?.act?.area === "ownership" && queue.act.item === session && queue;
      }, "The observer did not ask the owner"),
      answer.then(reply => assert.fail(`The read ended before contacting the owner: ${reply.status} ${reply.text}`)),
    ]);
    assert.equal(sent.act.body.kind, "conversations");
    assert.equal(sent.act.body.offset, offset || undefined);
    return { answer, sent };
  };
  const reply = async ({ answer, sent }, status, value = null) => {
    const workQueue = { acted: { id: sent.act.id, status, value }, ...(sent.memory ? { memory: true } : {}) };
    peer.send(workQueue);
    const result = await answer;
    assert.equal(result.status, 200, result.text);
    assert.deepEqual(result.json.owner, { key: member.key, name: member.name, scope: "session computer", local: false, reachable: true });
    return result.json;
  };
  const page = id => ({ messages: [{ id }], cursor: null });
  const oldAbsence = await begin();
  const newerPage = await reply(await begin(), 200, page("msg_newer"));
  assert.equal(newerPage.refresh, "live");
  const superseded = await reply(oldAbsence, 404);
  assert.deepEqual(superseded.data, newerPage.data);
  assert.equal(superseded.lastReceivedAt, newerPage.lastReceivedAt);

  const earlier = await begin("older");
  const gone = await reply(await begin(), 404);
  assert.equal(gone.state, "absent");
  assert.equal(gone.refresh, "live");
  const late = await reply(earlier, 200, page("msg_older"));
  assert.equal(late.state, "absent");
  assert.equal(late.data, undefined);
  assert.equal(late.lastReceivedAt, gone.lastReceivedAt);
  const failed = await reply(await begin("older"), 503);
  assert.equal(failed.refresh, "failed");
  assert.equal(failed.state, "absent");
  assert.equal(failed.lastReceivedAt, gone.lastReceivedAt);
  await child.stop();
  resident = await observer.start().ready();
  await until(async () => (await peer.receive())?.agents, "The member did not see the restarted observer");
  const afterRestart = await reply(await begin("older"), 503);
  assert.equal(afterRestart.state, "absent");
  assert.equal(afterRestart.lastReceivedAt, gone.lastReceivedAt);
  assert.equal((await reply(await begin(), 200, page("msg_returned"))).state, "received");
  assert.equal((await reply(await begin("older"), 503)).state, "neverReceived");
});

test("a conversation read follows a completed move and names the files the owner keeps", { timeout: 90000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const source = await computer("owner-read-source"), destination = await computer("owner-read-destination");
  const { main, member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(destination.home, relay.url, 2);
  const id = "ses_readAfterMoving";
  const message = "msg_ownerFile";
  const headers = { "x-kuvo-from": "app" };
  const chats = path.join(source.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  const managed = path.join(source.home, "attachments", id, "kept.txt");
  write(managed, "Owner keeps these bytes.");
  source.agents.seed(id, { title: "Owner read while moving", directory: chats, messages: [{
    id: message, type: "user", text: "Here is the document.",
    files: [{ name: "kept.txt", mime: "text/plain", source: { type: "uri", uri: pathToFileURL(managed).href } }],
  }] });
  const words = Array.from({ length: 601 }, (_, index) => String(index));
  const text = words.join(" "), edited = words.with(0, "first").with(600, "last").join(" ");
  const revision = "R".repeat(43);
  const note = { version: 1, notes: { carried: {
    versions: [
      { revision, deleted: false, fields: { text } },
      { revision: "S".repeat(43), deleted: false, fields: { text: edited },
        passages: { base: revision, fields: { text: [{ start: 0, end: 1201, text: edited.split(/( )/) }] } } },
    ], choices: [], receipts: [], additions: {},
  } } };
  const notePath = path.join("run/work/notes", id + ".ordinary.json");
  write(path.join(source.home, notePath), JSON.stringify(note));
  const origin = await source.start().ready(), target = await destination.start().ready();
  const read = async (box, computer, kind = "conversations") => {
    const route = `kuvo/data/owner?kind=${kind}&id=${id}&computer=${computer}&file=kept.txt&message=msg_missing`;
    const reply = await request(box, "GET", route, undefined, headers);
    assert.equal(reply.status, 200, reply.text);
    return reply.json;
  };
  await until(async () => (await request(origin, "GET", `kuvo/sessions/${id}/location`)).json?.place === "agents",
    "The source did not list the conversation");
  await readyToMove(origin, id, member);
  const before = await read(origin, main.key);
  assert.equal(before.owner.key, main.key);
  assert.equal(before.owner.local, true);
  assert.equal(before.refresh, "live");
  assert.deepEqual(before.unavailable, { files: [], messages: ["msg_missing"] });
  const moved = await request(origin, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  assert.equal(moved.status, 202, moved.text);
  await moveRetired(source, moved.json.move.id, () => "The source still holds the move", 45000);
  const remote = await read(origin, main.key);
  assert.equal(remote.owner.key, member.key);
  assert.equal(remote.owner.local, false);
  assert.equal(remote.refresh, "live");
  assert.deepEqual(remote.data.messages.filter(row => row.type === "user").map(row => row.id), [message]);
  assert.deepEqual(remote.unavailable, { files: ["kept.txt"], messages: ["msg_missing"] });
  const local = await read(target, member.key);
  assert.equal(local.owner.local, true);
  assert.deepEqual(local.data, remote.data);
  assert.deepEqual(local.unavailable, before.unavailable);
  const inventory = await read(origin, main.key, "sessionFiles");
  assert.equal(inventory.refresh, "live");
  assert.deepEqual(inventory.data, ["kept.txt"]);
  assert.deepEqual(inventory.unavailable.files, ["kept.txt"]);
  assert.deepEqual(readJSON(path.join(destination.home, notePath)).notes, note.notes);
});

test("Stop settles a running conversation so its move preserves the paused queue", { timeout: 90000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const source = await computer("move-stop-source"), destination = await computer("move-stop-destination");
  const { main, member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(destination.home, relay.url, 2);
  const id = "ses_stopDuringMove", session = `kuvo/sessions/${id}`;
  const chats = path.join(source.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  source.agents.seed(id, { title: "Already working", directory: chats });
  source.agents.script("Hold this turn", ["hang"]);
  const sourceProcess = source.start(), destinationProcess = destination.start();
  const [from, to] = await Promise.all([sourceProcess.ready(), destinationProcess.ready()]);
  await until(async () => (await request(from, "GET", session + "/location")).json?.place === "agents",
    "The source did not list the conversation");
  const started = await request(from, "POST", `kuvo/agents/api/session/${id}/prompt`,
    { id: "msg_runningBeforeMove", text: "Hold this turn" }, agentHeaders);
  assert.equal(started.status, 200, started.text);
  await until(() => source.agents.prompts().some(text => text.includes("Hold this turn")), "The source did not begin its turn");
  const waiting = await request(from, "POST", session + "/queue/add", { id: "msg_waitingTurn", text: "Keep the old names.", delivery: "queue" });
  assert.equal(waiting.status, 200, waiting.text);
  await until(async () => (await request(from, "GET", session + "/queue?items=1")).json?.items?.some(row => row.id === "msg_waitingTurn"), "The waiting prompt did not enter the agent inbox");
  await readyToMove(from, id, member);
  const begun = await request(from, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const held = begun.json.move;
  assert.equal(held.stage, "holding");
  await until(() => {
    const file = path.join(source.home, "run/moves", held.id + ".json");
    return fs.existsSync(file) && readJSON(file).step !== "check";
  }, "The destination did not accept the check and begin settling the turn");
  const stopped = await request(from, "POST", session + "/stop", {});
  assert.equal(stopped.status, 200, stopped.text);
  assert.equal(stopped.json.paused, true);
  await until(() => source.agents.sent("session/cancel").length === 1, "Stop did not cancel its running agent");
  await moveRetired(source, begun.json.move.id, () => sourceProcess.log(), 45000);
  const queue = await request(to, "GET", session + "/queue");
  assert.equal(queue.status, 200, queue.text);
  assert.equal(queue.json.paused, true);
  assert.deepEqual(queue.json.waiting?.map(message => [message.id, message.text]), [["msg_waitingTurn", "Keep the old names."]]);
  assert.deepEqual((await agentUsers(destination, id)).map(row => row.id), ["msg_runningBeforeMove"]);
  assert.equal(destination.agents.prompts().length, 0);
  const read = await request(from, "GET", `kuvo/data/owner?kind=sessionQueue&id=${id}`, undefined, { "x-kuvo-from": "app" });
  assert.equal(read.status, 200, read.text);
  assert.equal(read.json.refresh, "live");
  assert.equal(read.json.owner.key, member.key);
  assert.deepEqual(read.json.data, queue.json);
});

test("unlinking a destination with an unheard switch receipt leaves the source held", {
  timeout: 90000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, leases, relay } = await agentBench(t);
  const source = await computer("move-removal-source"), destination = await computer("move-removal-destination");
  const { main, member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(destination.home, relay.url, 2);
  const { setup: { id: setup } } = readJSON(path.join(source.home, "run/link.json"));
  const directory = path.join(source.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  const session = "ses_removedDestination";
  source.agents.seed(session, { title: "A held source", directory, messages: [{ id: "msg_original", type: "user", text: "Keep the original until it is safe." }] });
  const { openOneWay, Frame } = await testMail(t);
  let acknowledgement;
  t.after(relay.intercept(Buffer.from(member.address, "base64url"), Buffer.from(main.address, "base64url"), packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    let payload;
    try { ({ payload } = openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 1), Buffer.from(member.key, "base64url"))); }
    catch { return false; }
    if (JSON.parse(payload).move?.op !== "switched") return false;
    acknowledgement = packet;
    return true;
  }));
  const sourceProcess = source.start(), targetProcess = destination.start();
  const [origin] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  await until(() => leases.leaseFor(setup), "The move source did not lease the setup");
  await until(async () => (await request(origin, "GET", `kuvo/sessions/${session}/location`)).json?.place === "agents",
    "The source did not see its conversation");
  await readyToMove(origin, session, member);
  const move = await request(origin, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(move.status, 202, move.text);
  const id = move.json.move.id;
  await until(() => acknowledgement, "The destination did not confirm it had activated the conversation", 25000);
  const unlink = await request(origin, "DELETE", `kuvo/computers/${member.key}`, undefined, { "x-kuvo-from": "app" });
  assert.ok([200, 202].includes(unlink.status), unlink.text);
  await until(async () => {
    const setup = await request(origin, "GET", "kuvo/setup");
    return setup.status === 200 && !setup.json.computers.some(computer => computer.key === member.key);
  }, "The destination is still a member of the source's setup");
  relay.replay(acknowledgement);
  await sourceProcess.stop();
  const restarted = await source.start().ready();
  const listing = await request(restarted, "GET", "kuvo/moves");
  assert.equal(listing.json.moves.find(move => move.id === id)?.stage, "switching");
  assert.ok(listing.json.away.includes(session));
  const receipt = await request(restarted, "GET", "kuvo/moves/receipt?id=" + id);
  assert.equal(receipt.status, 200, receipt.text);
  assert.equal(receipt.json.state, "moving");
  assert.equal(receipt.json.move.stage, "switching");
  const blocked = await request(restarted, "POST", `kuvo/agents/api/session/${session}/prompt`, { text: "Do not run a second copy." }, agentHeaders);
  assert.equal(blocked.status, 409, blocked.text);
  assert.deepEqual(readJSON(path.join(agentFolder(source), session, "messages.json")).map(row => row.id), ["msg_original"]);
  assert.deepEqual((await agentUsers(destination, session)).map(row => row.id), ["msg_original"]);
});

/** Whether `peer`'s news sent since `after` (of what the relay delivered) is what `computer` has of it. One that
 *  restarts with the same to say only confirms what it said last, whose time then stays. */
function toldAgain(computer, peer, incoming, after) {
  const known = announcedAgents(computer.home)[peer.key];
  return incoming.sent(after).some(({ agents, agentsDelta, agentsAt }) => {
    const at = agents?.at ?? agentsDelta?.at ?? agentsAt;
    return at != null && at === known?.at;
  });
}

async function readyToMove(resident, session, peer) {
  let last;
  await until(async () => {
    const reply = await request(resident, "GET", "kuvo/moves/places?kind=chat&id=" + session);
    assert.equal(reply.status, 200, reply.text);
    last = reply.text;
    return reply.json.places.some(place => place.key === peer.key && place.ok);
  }, () => `The move to ${peer.name} did not become available: ${last}`, 15000, 100);
}

// Observe the durable outcome and the removal of the active journal. A receipt
// can already say "done" while the old computer is still retiring the folder.
async function moveRetired(computer, id, logs, wait = 20000) {
  const directory = path.join(computer.home, "run/moves");
  const outcome = path.join(directory, id + ".outcome.json");
  const journal = path.join(directory, id + ".json");
  try {
    // A directory watch can miss the journal's removal just after it starts.
    await until(() => fs.existsSync(outcome) && !fs.existsSync(journal),
      "Timed out waiting for move retirement", wait, 50);
  } catch (error) {
    // Nothing read here may hide why the wait failed: the journal can go meanwhile, or lack its list.
    let active = null, remaining = [], conversations = [];
    try { active = readJSON(journal); } catch {}
    const sessions = Array.isArray(active?.sessions) ? active.sessions : [];
    if (active?.lane) {
      const source = path.join(computer.home, "agents/sessions", active.thing);
      try { remaining = fs.readdirSync(source); } catch {}
      conversations = sessions.filter(session => hasAgentSession(computer, session));
    }
    // Tells a clean-up that failed and waits to try again (`cleanupPending`) from one still under way.
    throw new Error(`The move ${id} did not settle (${active?.stage}/${active?.step}, generation ${active?.generation})`
      + `\nBackup kept: ${active?.kept === true}, clean-up failed: ${active?.cleanupPending === true}`
      + `\nConversations still here: ${conversations.length} of ${sessions.length}`
      + `\nRemaining conversation files: ${remaining.join(", ")}\n${logs()}`, { cause: error });
  }
}

test("a move counts as retired only once its clean-up finished, not when its receipt says done", { timeout: 10000 }, async t => {
  const home = scratch();
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const computer = { home }, id = "mov_stillCleaning", sessions = ["ses_parent", "ses_first", "ses_second"];
  const journal = path.join(home, "run/moves", id + ".json");
  const outcome = path.join(home, "run/moves", id + ".outcome.json");
  const save = fields => write(journal, JSON.stringify({ formatVersion: 1, id, thing: sessions[0], role: "from",
    stage: "finishing", step: "done", lane: true, generation: 1, sessions, ...fields }));
  const remove = session => fs.rmSync(path.join(agentFolder(computer), session), { recursive: true });
  for (const session of sessions) write(path.join(agentFolder(computer), session, "session.json"), JSON.stringify({ id: session }));

  // Switched, its backup kept, one child gone: the receipt already says "done".
  save({ kept: true });
  remove("ses_second");
  await assert.rejects(moveRetired(computer, id, () => "the log", 100), error => {
    assert.match(error.message, /Backup kept: true, clean-up failed: false\nConversations still here: 2 of 3/);
    return true;
  });

  // A failed clean-up has an outcome too, but its journal stays for the next try.
  save({ kept: true, cleanupPending: true });
  write(outcome, JSON.stringify({ formatVersion: 1, ok: true }));
  await assert.rejects(moveRetired(computer, id, () => "the log", 100), /clean-up failed: true\nConversations still here: 2 of 3/);

  // A journal without its list, or one that can't be read, still says what the wait was for.
  for (const unreadable of [JSON.stringify({ id, thing: sessions[0], lane: true }), "{"]) {
    write(journal, unreadable);
    await assert.rejects(moveRetired(computer, id, () => "the log", 100), error => {
      assert.match(error.message, /did not settle[^]*Conversations still here: 0 of 0[^]*the log/);
      assert.match(error.cause.message, /Timed out waiting for move retirement/);
      return true;
    });
  }

  const retired = moveRetired(computer, id, () => "the log", 5000);
  remove("ses_first");
  remove("ses_parent");
  fs.rmSync(journal);
  await retired;
  assert.deepEqual(agentSessionIds(computer), []);
});

test("a Codex conversation brings its native rollout and portable rows to another computer", {
  timeout: 180000,
}, async t => {
  const { computer, relay } = await conformanceBench(t, { agents: true });
  const configure = folder => {
    const root = path.join(folder, "account");
    standInCodex(root);
    return { CODEX_HOME: path.join(root, ".codex"), KUVO_CODEX_ROOT: root };
  };
  const binary = boxBinary();
  const source = await computer("native-source", binary, configure);
  const target = await computer("native-target", binary, configure);
  const { main, member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(target.home, relay.url, 2);
  const id = "ses_nativeMove", native = "0198a3c2-1111-4abc-8def-000000000001";
  const chats = path.join(source.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  seedCodexSession(source.home, id, { directory: chats, state: { codexThread: native }, metadata: { kuvo: { chat: chats } } });
  const folder = path.join(source.home, "agents/sessions", id);
  write(path.join(folder, "agent.json"), JSON.stringify({ threads: { "codex-cli": { state: { codexThread: native }, seen: "msg_first" } } }));
  write(path.join(folder, "messages.json"), JSON.stringify([{ type: "user", id: "msg_first", text: "Our first request", time: { created: 1 } }]));
  const relative = path.join("sessions", "2025", "11", "07", `rollout-2025-11-07T00-00-00-${native}.jsonl`);
  const rollout = JSON.stringify({ type: "session_meta", payload: { id: native, cwd: chats } }) + "\n";
  write(path.join(source.env.CODEX_HOME, relative), rollout);
  const srcProcess = source.start(), targetProcess = target.start();
  let [src, dest] = await Promise.all([srcProcess.ready(), targetProcess.ready()]);
  await until(() => {
    try { return announcedAgents(source.home)[member.key]?.features?.includes("moves.two-computers"); }
    catch { return false; }
  }, "The source did not hear from the destination", 15000);
  await readyToMove(src, id, member);
  const begun = await request(src, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const movement = begun.json.move.id;
  const result = await until(async () => {
    const response = await request(src, "GET", "kuvo/moves/receipt?id=" + movement);
    return ["done", "failed"].includes(response.json?.state) && response.json;
  }, () => srcProcess.log() + "\n" + targetProcess.log(), 60000);
  assert.equal(result.state, "done", JSON.stringify(result));
  await moveRetired(source, movement, () => srcProcess.log() + "\n" + targetProcess.log());
  assert.equal(fs.readFileSync(path.join(target.env.CODEX_HOME, relative), "utf8"), rollout);
  assert.equal(fs.existsSync(folder), false);
  const placed = await request(dest, "GET", `kuvo/agents/api/session/${id}`, undefined, agentHeaders);
  assert.equal(placed.status, 200, placed.text);
  const header = placed.json.data ?? placed.json;
  assert.equal(header.location.directory, path.join(target.home, "chats"));
  const rows = await target.agents.rows(dest, id);
  assert.equal(rows.find(row => row.id === "msg_first")?.text, "Our first request");
  assert.equal(rows.find(row => row.id === "msg_first")?.time.origin, main.key);
  const sent = await request(dest, "POST", `kuvo/agents/api/session/${id}/prompt`, { id: "msg_second", text: "Carry on" }, agentHeaders);
  assert.equal(sent.status, 200, sent.text);
  const heard = path.join(target.env.HOME, "codex-heard.jsonl");
  const resumed = await until(() => {
    try { return fs.readFileSync(heard,"utf8").split("\n").slice(0, -1).map(line => JSON.parse(line)).find(line => line.message?.method === "thread/resume"); }
    catch { return false; }
  }, () => targetProcess.log(), 20000);
  assert.equal(resumed.message.params.threadId, native);
  // The carried rows can already contain an idle from repair of the old source turn.
  // Wait for the destination's own reply and idle after its newly accepted message.
  let latest;
  const firstReply=await until(async()=>{latest=await target.agents.rows(dest,id);const at=latest.findIndex(row=>row.id==="msg_second");if(at<0)return false;const own=latest.slice(at+1);return own.some(row=>row.type==="idle")&&own.find(row=>row.type==="assistant"&&row.time?.created);},()=>["The destination's native reply did not end.",JSON.stringify(latest).slice(-4000),targetProcess.log()].join("\n"),20000);
  assert.equal(fs.readFileSync(path.join(source.env.CODEX_HOME, relative), "utf8"), rollout, "The retained native conversation went too soon.");
  const left=path.join(source.home,"run/moves/left.json");
  assert.equal(readJSON(left).find(row=>row.id===movement)?.ranAt,undefined);
  await srcProcess.stop();
  const restartedSource=source.start();src=await restartedSource.ready();
  const ran=await until(()=>{
    try{return readJSON(left).find(row=>row.id===movement)?.ranAt;}catch{return false;}
  },()=>restartedSource.log()+"\n"+targetProcess.log(),30000);
  assert.equal(ran,Math.max(firstReply.time.created,readJSON(left).find(row=>row.id===movement).at));
  assert.ok(fs.existsSync(path.join(source.env.CODEX_HOME,relative)));
  const later = rollout + JSON.stringify({ type: "fixture", text: "New turn" }) + "\n";
  write(path.join(target.env.CODEX_HOME, relative), later);
  await readyToMove(dest, id, main);
  const back = await request(dest, "POST", "kuvo/moves", { kind: "chat", id, to: main.key, receipt: true });
  assert.equal(back.status, 202, back.text);
  const returned = await until(async () => {
    const response = await request(dest, "GET", "kuvo/moves/receipt?id=" + back.json.move.id);
    return ["done", "failed"].includes(response.json?.state) && response.json;
  }, () => targetProcess.log() + "\n" + srcProcess.log(), 60000);
  assert.equal(returned.state, "done", JSON.stringify(returned));
  await moveRetired(target, back.json.move.id, () => targetProcess.log() + "\n" + srcProcess.log());
  const closed = fs.readFileSync(heard, "utf8").split("\n").slice(0, -1).map(line => JSON.parse(line))
    .some(line => line.message?.method === "thread/unsubscribe" && line.message.params?.threadId === native);
  assert.ok(closed, "The source's native conversation was not closed before carrying it back.");
  assert.equal(fs.readFileSync(path.join(source.env.CODEX_HOME, relative), "utf8"), later);
  assert.match((await source.agents.rows(src, id)).find(row => row.id === "msg_second")?.text ?? "", /^Carry on(?:\n|$)/);
});

test("an agent without portable native files starts from the carried transcript and attachment", {
  timeout: 120000,
}, async t => {
  const { computer, relay } = await conformanceBench(t, { agents: true });
  const source = await computer("handover-source"), target = await computer("handover-target");
  const { member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(target.home, relay.url, 2);
  const id = "ses_handoverMove";
  const chats = path.join(source.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  const attachment = path.join(source.home, "attachments", id, "input.txt");
  write(attachment, "Carried bytes");
  source.agents.seed(id, {
    directory: chats, metadata: { kuvo: { chat: chats } }, state: { acpSession: "native-before", acpInstructed: true },
    messages: [{ type: "user", id: "msg_first", text: "Earlier question", files: [{ name: "input.txt", mime: "text/plain", source: { type: "uri", uri: pathToFileURL(attachment).href } }] },
      { type: "assistant", id: "msg_reply", content: [{ type: "text", text: "Earlier answer" }] }],
  });
  const srcProcess = source.start(), targetProcess = target.start();
  const [src, dest] = await Promise.all([srcProcess.ready(), targetProcess.ready()]);
  await until(() => {
    try { return announcedAgents(source.home)[member.key]?.features?.includes("moves.two-computers"); }
    catch { return false; }
  }, "The source did not hear from the destination", 15000);
  await readyToMove(src, id, member);
  const places = await request(src, "GET", "kuvo/moves/places?kind=chat&id=" + id);
  assert.equal(places.json.stays?.startsOver, "Antigravity", places.text);
  const begun = await request(src, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const movement = begun.json.move.id;
  const result = await until(async () => {
    const response = await request(src, "GET", "kuvo/moves/receipt?id=" + movement);
    return ["done", "failed"].includes(response.json?.state) && response.json;
  }, () => srcProcess.log() + "\n" + targetProcess.log(), 60000);
  assert.equal(result.state, "done", JSON.stringify(result));
  await moveRetired(source, movement, () => srcProcess.log() + "\n" + targetProcess.log());
  const rows = await target.agents.rows(dest, id);
  const input = rows.find(row => row.id === "msg_first");
  assert.equal(input?.text, "Earlier question");
  const uri = input.files[0].source.uri;
  const local = fileURLToPath(uri);
  assert.ok(local.startsWith(path.join(target.home, "attachments", id) + path.sep), local);
  assert.equal(fs.readFileSync(local, "utf8"), "Carried bytes");
  const next = await request(dest, "POST", `kuvo/agents/api/session/${id}/prompt`, { id: "msg_next", text: "Continue" }, agentHeaders);
  assert.equal(next.status, 200, next.text);
  const prompt = await until(() => target.agents.prompts().at(-1), () => targetProcess.log(), 20000);
  assert.match(prompt, /Earlier question/);
  assert.match(prompt, /Earlier answer/);
  assert.match(prompt, /Continue/);
  assert.ok(target.agents.sent("session/new").length >= 1);
});

test("a Claude Code chat carries its native files and merges shared memory beside existing memory", {
  timeout: 120000,
}, async t => {
  const { computer, relay } = await conformanceBench(t, { agents: true });
  const binary = boxBinary();
  const configure = folder => claudeEnvironment(binary, path.join(folder,"box"), isolatedEnv(folder), { turns: true });
  const source = await computer("claude-chat-source", binary, configure), target = await computer("claude-chat-target", binary, configure);
  const { member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(target.home, relay.url, 2);
  const id = "ses_claudeMove", native = "0198a3c2-1111-4abc-8def-000000000002";
  const chats = path.join(source.home,"chats"), newChats = path.join(target.home,"chats");
  const project = (computer, directory) => path.join(computer.env.HOME,".claude","projects",directory.replace(/[^a-zA-Z0-9]/g,"-"));
  fs.mkdirSync(chats,{recursive:true});
  seedClaudeSession(source.home,id,{directory:chats,model:"opus"});
  write(path.join(source.home,"agents/sessions",id,"agent.json"),JSON.stringify({threads:{"claude-code":{state:{claudeSession:native,claudeStarted:true}}}}));
  const original = project(source,chats), placed = project(target,newChats);
  const nativeText=JSON.stringify({type:"user",cwd:chats})+"\n";
  write(path.join(original,native+".jsonl"),nativeText);
  write(path.join(original,native,"subagents","task.jsonl"),"{}\n");
  write(path.join(original,"memory","MEMORY.md"),"From the source.\n");
  write(path.join(original,"memory","only-source.md"),"Remember this.\n");
  write(path.join(placed,"memory","MEMORY.md"),"Keep the destination's memory.\n");
  const srcProcess=source.start(), targetProcess=target.start();
  const [src,dest]=await Promise.all([srcProcess.ready(),targetProcess.ready()]);
  await until(()=>{try{return announcedAgents(source.home)[member.key]?.features?.includes("moves.two-computers");}catch{return false;}},"The source did not hear from the destination",15000);
  await readyToMove(src,id,member);
  if(process.platform!=="win32"){
    const outside=path.join(source.home,"outside-native.txt");write(outside,"Not a native conversation.");
    const link=path.join(original,native,"elsewhere");fs.symlinkSync(outside,link);
    const denied=await request(src,"POST","kuvo/moves",{kind:"chat",id,to:member.key},undefined,45000);
    assert.equal(denied.status,409,denied.text);
    assert.match(denied.json.message,/something that isn't a plain file \(elsewhere\)/i);
    assert.equal(fs.readFileSync(path.join(original,native+".jsonl"),"utf8"),nativeText);
    assert.equal(fs.readFileSync(outside,"utf8"),"Not a native conversation.");
    assert.ok(fs.existsSync(path.join(source.home,"agents/sessions",id,"session.json")));
    assert.ok(!fs.existsSync(path.join(target.home,"agents/sessions",id)));
    fs.unlinkSync(link);
  }
  await readyToMove(src,id,member);
  const begun=await request(src,"POST","kuvo/moves",{kind:"chat",id,to:member.key,receipt:true});
  assert.equal(begun.status,202,begun.text);
  const movement=begun.json.move.id;
  const result=await until(async()=>{const response=await request(src,"GET","kuvo/moves/receipt?id="+movement);return ["done","failed"].includes(response.json?.state)&&response.json;},()=>srcProcess.log()+"\n"+targetProcess.log(),60000);
  assert.equal(result.state,"done",JSON.stringify(result));
  await moveRetired(source,movement,()=>srcProcess.log()+"\n"+targetProcess.log());
  assert.equal(fs.readFileSync(path.join(placed,native+".jsonl"),"utf8"),nativeText);
  assert.equal(fs.readFileSync(path.join(placed,native,"subagents","task.jsonl"),"utf8"),"{}\n");
  assert.equal(fs.readFileSync(path.join(placed,"memory","MEMORY.md"),"utf8"),"Keep the destination's memory.\n");
  assert.equal(fs.readFileSync(path.join(placed,"memory","only-source.md"),"utf8"),"Remember this.\n");
  const beside=fs.readdirSync(path.join(placed,"memory")).find(name=>/^moved-.*-MEMORY\.md$/.test(name));
  assert.ok(beside);
  assert.equal(fs.readFileSync(path.join(placed,"memory",beside),"utf8"),"From the source.\n");
  const info=await request(dest,"GET",`kuvo/agents/api/session/${id}`,undefined,agentHeaders);
  assert.equal(info.status,200,info.text);
  assert.equal((info.json.data??info.json).metadata?.kuvo?.chat,newChats);
  assert.equal((info.json.data??info.json).time.updated,1);
});

test("a move leaves another session's native conversation and the source untouched", {
  timeout: 120000,
},async t=>{
  const {computer,relay}=await conformanceBench(t,{agents:true});
  const binary=boxBinary(),configure=folder=>{
    const root=path.join(folder,"account");standInCodex(root);
    return {CODEX_HOME:path.join(root,".codex"),KUVO_CODEX_ROOT:root};
  };
  const source=await computer("collision-source",binary,configure),target=await computer("collision-target",binary,configure);
  const {member}=seedPeerSetup(source.home,relay.url);seedPeerSetup(target.home,relay.url,2);
  const moving="ses_nativeCollision",local="ses_nativeLocal",native="0198a3c2-1111-4abc-8def-000000000003";
  const relative=path.join("sessions","2025","11","07",`rollout-2025-11-07T00-00-00-${native}.jsonl`);
  for(const [computer,id,text] of [[source,moving,"source"],[target,local,"destination"]]){
    const chats=path.join(computer.home,"chats");fs.mkdirSync(chats,{recursive:true});
    seedCodexSession(computer.home,id,{directory:chats,state:{codexThread:native}});
    write(path.join(computer.env.CODEX_HOME,relative),JSON.stringify({text})+"\n");
  }
  const srcProcess=source.start(),targetProcess=target.start();const [src,dest]=await Promise.all([srcProcess.ready(),targetProcess.ready()]);
  await until(()=>{try{return announcedAgents(source.home)[member.key]?.features?.includes("moves.two-computers");}catch{return false;}},"The source did not hear from the destination",15000);
  await readyToMove(src,moving,member);
  const begun=await request(src,"POST","kuvo/moves",{kind:"chat",id:moving,to:member.key,receipt:true});assert.equal(begun.status,202,begun.text);
  const movement=begun.json.move.id;
  const result=await until(async()=>{const response=await request(src,"GET","kuvo/moves/receipt?id="+movement);return ["done","failed"].includes(response.json?.state)&&response.json;},()=>srcProcess.log()+"\n"+targetProcess.log(),60000);
  assert.equal(result.state,"failed",JSON.stringify(result));
  assert.match(result.message,/conversation.*already/i);
  assert.ok(fs.existsSync(path.join(source.home,"agents/sessions",moving,"session.json")));
  assert.ok(fs.existsSync(path.join(target.home,"agents/sessions",local,"session.json")));
  assert.ok(!fs.existsSync(path.join(target.home,"agents/sessions",moving,"session.json")));
  for(const [computer,text] of [[source,"source"],[target,"destination"]])assert.deepEqual(JSON.parse(fs.readFileSync(path.join(computer.env.CODEX_HOME,relative),"utf8")),{text});
});

test("a native conversation keeps its paused path-only queued attachment on the destination", {
  timeout: 120000,
}, async t => {
  const { computer, relay } = await conformanceBench(t, { agents: true });
  const source = await computer("native-queue-source"), target = await computer("native-queue-target");
  const { member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(target.home, relay.url, 2);
  const id = "ses_nativeQueue", item = "msg_nativeBinary", data = Buffer.of(0, 255, 99);
  const directory = path.join(source.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  source.agents.seed(id, { directory, metadata: { kuvo: { chat: directory } } });
  const srcProcess = source.start(), targetProcess = target.start();
  const [src, dest] = await Promise.all([srcProcess.ready(), targetProcess.ready()]);
  const route = `kuvo/sessions/${id}`;
  assert.equal((await request(src, "POST", route + "/stop")).status, 200);
  const queued = await request(src, "POST", route + "/queue/add", { id: item, text: "Keep this native attachment", files: [{ name: "native.lock", uri: "data:application/octet-stream;base64," + data.toString("base64") }] });
  assert.equal(queued.status, 200, queued.text);
  assert.equal(queued.json.waits, true, queued.text);
  await readyToMove(src, id, member);
  const begun = await request(src, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const movement = begun.json.move.id;
  const result = await until(async () => { const response = await request(src, "GET", "kuvo/moves/receipt?id=" + movement); return ["done", "failed"].includes(response.json?.state) && response.json; }, () => srcProcess.log() + "\n" + targetProcess.log(), 60000);
  assert.equal(result.state, "done", JSON.stringify(result));
  await moveRetired(source, movement, () => srcProcess.log() + "\n" + targetProcess.log());
  const waiting = await request(dest, "GET", route + "/queue");
  assert.equal(waiting.status, 200, waiting.text);
  assert.equal(waiting.json.waiting[0]?.id, item);
  assert.equal(waiting.json.paused, true);
  const pending = savedQueue(target.home, id).waiting[0].message;
  const file = pending.text.split("\n").find(line => line.endsWith(path.sep + "native.lock"));
  assert.ok(file?.startsWith(path.join(target.home, "attachments") + path.sep), pending.text);
  const opened = await request(dest, "GET", `kuvo/file?withMode=1&uri=${encodeURIComponent(pathToFileURL(file).href)}`);
  assert.equal(opened.status, 200, opened.text);
  assert.deepEqual(opened.bytes, data);
});

for (const older of [undefined, process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN]) test(`a bot moves its workspace, memory and native conversation as one held family${older ? ", there and back from a computer on a released Kuvo" : ""}`, {
  timeout: 180000,
}, async t => {
  const { computer, relay } = await conformanceBench(t, { agents: true });
  const binary = boxBinary();
  const configure = folder => claudeEnvironment(binary, path.join(folder, "box"), isolatedEnv(folder), { turns: true, stands: folder.endsWith("source") ? "opus" : "sonnet" });
  const source = await computer("bot-source", binary, configure), target = await computer("bot-target", older ? boxBinary(older) : binary, configure);
  const { main, member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(target.home, relay.url, 2);
  const bot = "bot_portable", id = "ses_botMove", child = "ses_botChild", native = "0198a3c2-1111-4abc-8def-000000000005";
  const folder = path.join(source.home, "bots", bot), placed = path.join(target.home, "bots", bot);
  const workspace = path.join(folder, "workspace"), destination = path.join(placed, "workspace");
  const at = "2026-10-01T09:00:00Z";
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Portable", job: "", model: { providerID: "claude-code", id: "default" }, look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "via"), "bridge");
  write(path.join(folder, "session"), id);
  write(path.join(folder, "directory"), workspace);
  write(path.join(workspace, "note.txt"), "A bot's workspace.");
  // Extending the file without writing allocates a hole on supporting filesystems.
  const sparse = path.join(workspace, "recording.bin");
  write(sparse, "start");
  fs.truncateSync(sparse, 256 * 1024);
  const recording = fs.readFileSync(sparse);
  if (process.platform !== "win32") fs.symlinkSync("note.txt", path.join(workspace,"alias.txt"));
  write(path.join(folder, "memory", "MEMORY.md"), "What it knows.");
  write(path.join(folder, "wakes", "4102444800-Port01-1d"), "Look at the plants.");
  seedClaudeSession(source.home, id, { directory: workspace, model: "default" });
  seedClaudeSession(source.home, child, { directory: workspace, model: "opus" });
  for (const [session,parent] of [[id,null],[child,id]]) {
    const file = path.join(source.home,"agents/sessions",session,"session.json");
    const saved = readJSON(file);
    saved.metadata = { kuvo: { bot } };
    if(parent) saved.parentID = parent;
    else saved.permissions = [{ action: "external_directory", resource: path.join(folder, "*"), effect: "allow" }];
    write(file, JSON.stringify(saved));
  }
  write(path.join(source.home,"agents/sessions",id,"agent.json"), JSON.stringify({ threads: { "claude-code": { state: { claudeSession: native, claudeStarted: true } } } }));
  const project = (computer, directory) => path.join(computer.env.HOME,".claude","projects",directory.replace(/[^a-zA-Z0-9]/g,"-"));
  const own = JSON.stringify({ type: "user", cwd: workspace }) + "\n";
  write(path.join(project(source,workspace),native+".jsonl"),own);
  // A project-owned bot and a portable bot are different kinds of bot. Seed
  // both before the resident starts: rewriting bot.json under a live resident
  // races its job/description migration and isn't how a bot changes projects.
  const projectBot = "bot_projectOwned", projectSession = "ses_projectOwned";
  const projectFolder = path.join(source.home, "bots", projectBot);
  const projectDirectory = path.join(source.env.HOME, "fixtureProject");
  fs.mkdirSync(projectDirectory, { recursive: true });
  write(path.join(projectFolder, "bot.json"), JSON.stringify({
    ...readJSON(path.join(folder, "bot.json")), id: projectBot, name: "Project bot", project: projectDirectory,
  }));
  write(path.join(projectFolder, "via"), "bridge");
  write(path.join(projectFolder, "session"), projectSession);
  write(path.join(projectFolder, "directory"), projectDirectory);
  seedClaudeSession(source.home, projectSession, { directory: projectDirectory, model: "default" });
  const projectHeader = path.join(source.home, "agents/sessions", projectSession, "session.json");
  write(projectHeader, JSON.stringify({ ...readJSON(projectHeader), metadata: { kuvo: { bot: projectBot } } }));
  // (What a bot is told is made from these words: a home without them has no bots to tell.)
  write(path.join(target.home,"bin/bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  const srcProcess=source.start(),targetProcess=target.start();
  const [src,dest]=await Promise.all([srcProcess.ready(),targetProcess.ready()]);
  // The source's public move view says when the destination is ready.
  let firstPlaces;
  await until(async()=>{firstPlaces=await request(src,"GET",`kuvo/moves/places?kind=bot&id=${bot}`);return firstPlaces.status===200&&firstPlaces.json.places.some(place=>place.key===member.key&&place.ok);},()=>["The source did not see the destination's move capability.",firstPlaces?.text,srcProcess.log(),targetProcess.log()].join("\n"),15000);
  // A project-owned bot cannot leave its project's computer.
  const projectPlaces=await request(src,"GET",`kuvo/moves/places?kind=bot&id=${projectBot}`);
  assert.equal(projectPlaces.status,200,projectPlaces.text);
  const projectPlace = projectPlaces.json.places.find(place => place.key === member.key);
  assert.equal(projectPlace?.ok, false, projectPlaces.text);
  assert.equal(projectPlace?.note,"Works in a project",projectPlaces.text);
  const refused=await request(src,"POST","kuvo/moves",{kind:"bot",id:projectBot,to:member.key,receipt:true});
  assert.equal(refused.status,409,refused.text);
  assert.equal(refused.json.message, projectPlace.why);
  assert.equal(wakesOf(source.home, projectBot).hold, null);
  if (process.platform !== "win32") {
    const outside=path.join(source.home,"external-fixture.txt");write(outside,"outside the bot");
    const link=path.join(workspace,"external-tool");fs.symlinkSync(outside,link);
    const expected="Portable’s folder has a link that wouldn’t work on another computer (workspace/external-tool), which can’t move to another computer. Remove it, then move Portable.";
    const places=await request(src,"GET",`kuvo/moves/places?kind=bot&id=${bot}`);
    const here=places.json.places.find(place=>place.key===member.key);
    assert.equal(here.ok,false,places.text);assert.equal(here.why,expected);assert.equal(here.note,"Has a link that can’t move");
    const denied=await request(src,"POST","kuvo/moves",{kind:"bot",id:bot,to:member.key,receipt:true});
    assert.equal(denied.status,409,denied.text);assert.equal(denied.json.message,expected);
    assert.equal(wakesOf(source.home, bot).hold, null);assert.ok(!fs.existsSync(placed));
    assert.equal(fs.readFileSync(outside,"utf8"),"outside the bot");fs.unlinkSync(link);
  }
  const move = async (from, to) => {
    await until(async()=>{
      const places=await request(from,"GET",`kuvo/moves/places?kind=bot&id=${bot}`);
      assert.equal(places.status,200,places.text);
      return places.json.places.some(place=>place.key===to.key&&place.ok);
    },"The bot's move did not become available",15000);
    const begun=await request(from,"POST","kuvo/moves",{kind:"bot",id:bot,to:to.key,receipt:true});
    assert.equal(begun.status,202,begun.text);
    const movement=begun.json.move.id;
    const result=await until(async()=>{const response=await request(from,"GET","kuvo/moves/receipt?id="+movement);return ["done","failed"].includes(response.json?.state)&&response.json;},()=>srcProcess.log()+"\n"+targetProcess.log(),60000);
    assert.equal(result.state,"done",JSON.stringify(result));
    return movement;
  };
  const gone=await move(src,member);
  await moveRetired(source,gone,()=>srcProcess.log()+"\n"+targetProcess.log());
  assert.ok(!fs.existsSync(folder));
  // Its wake-ups went along, and run there.
  const wakes=async computer=>{const {paused,wakes}=(await request(computer,"GET",`kuvo/wakes/${id}`,undefined,{"x-kuvo-from":"app"})).json;return [paused,...wakes.map(wake=>[wake.id,wake.note])];};
  assert.equal(wakesOf(source.home,bot).there,false);
  assert.deepEqual(await wakes(dest),[false,["4102444800-Port01-1d","Look at the plants."]]);
  assert.ok(!fs.existsSync(path.join(placed,"wakes.json")));
  assert.equal(fs.readFileSync(path.join(destination,"note.txt"),"utf8"),"A bot's workspace.");
  assert.deepEqual(fs.readFileSync(path.join(destination, "recording.bin")), recording);
  if(process.platform!=="win32") assert.equal(fs.readlinkSync(path.join(destination,"alias.txt")),"note.txt");
  const departed=await request(src,"GET","kuvo/moves");
  assert.deepEqual((departed.json.moved??[]).map(row=>row.session).sort(),[id,child].sort());
  assert.equal(fs.readFileSync(path.join(placed,"memory","MEMORY.md"),"utf8"),"What it knows.");
  assert.equal(fs.readFileSync(path.join(project(target,destination),native+".jsonl"),"utf8"),own);
  const session=await request(dest,"GET",`kuvo/agents/api/session/${id}`,undefined,agentHeaders);
  assert.equal(session.status,200,session.text);
  assert.equal((session.json.data??session.json).location.directory,destination);
  const brought=await request(dest,"GET",`kuvo/agents/api/session/${child}`,undefined,agentHeaders);
  assert.equal(brought.status,200,brought.text);
  assert.equal((brought.json.data??brought.json).parentID,id);
  assert.equal(readJSON(path.join(placed,"bot.json")).model.id,"opus");
  if(!older) assert.equal(fs.readFileSync(path.join(placed,"directory"),"utf8"),destination);
  assert.equal((session.json.data??session.json).model.id,"opus");
  // Its own rules name its folder here, with nothing restarted: its memory is its own to change.
  if(!older) {
    const own=home=>(readJSON(path.join(home,"agents/sessions",id,"session.json")).permissions??[])
      .filter(rule=>rule.action==="external_directory"&&rule.resource.endsWith(path.join(bot,"*"))).map(rule=>rule.resource);
    await until(()=>own(target.home).includes(path.join(placed,"*")),()=>"Its rules name "+JSON.stringify(own(target.home)),15000);
    assert.deepEqual(own(target.home),[path.join(placed,"*")]);
    assert.equal(readJSON(path.join(placed,"told.json")).rules,placed);
  }
  write(path.join(placed,"memory","there.md"),"Learned there.");
  for(const [to,body] of [["/cancel",{wake:"4102444800-Port01-1d"}],["",{due:4102444900,note:"Set there."}]]){
    const changed=await request(dest,"POST",`kuvo/wakes/${id}${to}`,body,{"x-kuvo-from":"app"});
    assert.equal(changed.status,200,changed.text);
  }
  const there=await wakes(dest);
  const back=await move(dest,main);
  await moveRetired(target,back,()=>srcProcess.log()+"\n"+targetProcess.log());
  assert.equal(fs.readFileSync(path.join(folder,"memory","there.md"),"utf8"),"Learned there.");
  assert.deepEqual(fs.readFileSync(sparse), recording);
  assert.ok(!fs.existsSync(placed));
  assert.equal(there.length,2);
  assert.deepEqual(await wakes(src),there);
});

test("a resident keeps the saved draft pending while a recovered move holds its session", {
  timeout: 45000,
}, async t => {
  const { computer } = await agentBench(t);
  const here = await computer("held-draft");
  const session = "ses_heldDraft";
  const draft = { id: "msg_heldDraft", text: "Keep it until this session can take it.", message: {} };
  here.agents.seed(session, { directory: path.join(here.home, "chats") });
  here.agents.seed("ses_available", { directory: path.join(here.home, "chats") });
  const journal = path.join(here.home, "run/moves/mov_heldDraft.json");
  write(journal, JSON.stringify({ formatVersion: 1, id: "mov_heldDraft", role: "to", stage: "copying", kind: "chat", thing: session,
    from: "other", to: "local", peer: "other", sessions: [session], started: Date.now(), safeSwitch: true,
    complete: true, setUpAt: Date.now(), lane: true }));
  const first = here.start();
  const headers = { "x-kuvo-from": "app" };
  const answer = await request(await first.ready(), "POST", `kuvo/sessions/${session}/delivery?computer=here`, draft, headers);
  assert.equal(answer.status, 202, answer.text);
  assert.equal(answer.json.status, "pending");
  await first.stop();
  const restarted = await here.start().ready();
  const other = await request(restarted, "POST", "kuvo/sessions/ses_available/delivery?computer=here",
    { id: "msg_available", text: "This conversation can take another message.", message: {} }, headers);
  assert.equal(other.status, 202, other.text);
  await until(async () => (await request(restarted, "GET", `kuvo/data/messages/${other.json.operation}`, undefined, headers)).json?.status === "committed",
    "The worker did not reach another draft after the held one", 12000);
  assert.ok(!here.agents.prompts().some(text => text.includes(draft.text)));
  const receipt = `kuvo/data/messages/${answer.json.operation}`;
  assert.equal((await request(restarted, "GET", receipt, undefined, headers)).json.status, "pending");
  fs.unlinkSync(journal);
  await until(async () => (await request(restarted, "GET", receipt, undefined, headers)).json?.status === "committed",
    "The saved draft did not reach the released session", 12000);
  await until(async () => (await agentUsers(here, session)).some(row => row.id === draft.id), "The released agent did not receive the saved draft");
  assert.deepEqual((await agentUsers(here, session)).map(row => row.id), [draft.id]);
});

test("a source resumes the original only after the destination proves it dropped its copy", {
  timeout: 60000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("drop-proof-source"), there = await computer("drop-proof-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_dropProof", directory = path.join(here.home, "chats");
  write(path.join(here.home, "wakes", session, "paused"), "user-paused");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { title: "Trip plans", directory });
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  const codec = await testMail(t);
  const outgoing = mailBetween(relay, codec, here, there);
  const incoming = mailBetween(relay, codec, there, here);
  let firstPart, switching, dropProof, holdPart = true;
  t.after(relay.intercept(from, to, packet => {
    const move = outgoing.read(packet)?.move;
    if (move?.op === "part" && holdPart) {
      firstPart ??= move;
      return true;
    }
    if (move?.op === "switch") {
      switching = move;
      return true;
    }
    return false;
  }));
  const releaseProof = relay.intercept(to, from, packet => {
    const move = incoming.read(packet)?.move;
    if (move?.op !== "dropped") return false;
    dropProof = move;
    return true;
  });
  t.after(releaseProof);
  const sourceProcess = here.start(), destinationProcess = there.start();
  const [source] = await Promise.all([sourceProcess.ready(), destinationProcess.ready()]);
  await readyToMove(source, session, member);
  const conversation = "kuvo/sessions/" + session;
  const stopped = await request(source, "POST", conversation + "/stop");
  assert.equal(stopped.json?.paused, true, stopped.text);
  const queue = conversation + "/queue", waiting = ["msg_firstHeld", "msg_secondHeld"];
  for (const [index, id] of waiting.entries()) {
    const added = await request(source, "POST", queue + "/add", { id, text: "Waiting prompt " + index });
    assert.equal(added.json?.waits, true, added.text);
  }
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  await until(() => firstPart, "The source did not prepare its copy");
  const edits = await Promise.all([
    request(source, "DELETE", queue + "/" + waiting[0]),
    request(source, "POST", queue + "/add", { id: "msg_insertHeld", text: "Undo removal", before: waiting[0] }),
    request(source, "POST", queue + "/resume", {}),
  ]);
  for (const edit of edits) {
    assert.equal(edit.status, 409, edit.text);
    assert.match(edit.json.message, /owner changes|moving to another computer/);
  }
  holdPart = false;
  outgoing.send({ move: firstPart });
  const { id, generation, hash } = await until(() => switching, "The source did not attempt to switch");
  incoming.send({ move: { op: "failed", id, generation, hash, message: "The destination ran out of disk space." } });
  incoming.send({ move: { op: "dropped", id, generation: generation + 1, hash, neverSwitched: true } });
  outgoing.send({ move: { op: "drop", id, generation, hash } });
  await until(() => dropProof, "The destination did not prove its copy was dropped");
  const route = "kuvo/moves/receipt?id=" + id;
  assert.equal((await request(source, "GET", route)).json.state, "moving");
  assert.equal(wakesOf(here.home, session).hold, "moving:" + id);

  releaseProof();
  incoming.send({ move: dropProof });
  await moveRetired(here, id, () => sourceProcess.log() + "\n" + destinationProcess.log());
  const result = await request(source, "GET", route);
  assert.deepEqual(result.json, { state: "failed", message: "“Trip plans” couldn’t be set up there, so it stayed here. Try again." });
  assert.equal(wakesOf(here.home, session).hold, "user-paused");
  assert.ok(hasAgentSession(here, session));
  await until(() => !hasAgentSession(there, session), "The destination did not remove the dropped copy");
  const restored = await request(source, "GET", queue);
  assert.equal(restored.json?.paused, true, restored.text);
  assert.deepEqual(restored.json.waiting.map(item => item.id), waiting);
  assert.deepEqual(savedQueue(here.home, session).waiting.map(row => row.id), waiting);
  const removed = await request(source, "DELETE", queue + "/" + waiting[0]);
  assert.equal(removed.status, 200, removed.text);
  assert.deepEqual((await request(source, "GET", queue)).json.waiting.map(item => item.id), [waiting[1]]);
});

test("a destination rolls back the import that stopped before recording arrival during restart", { timeout: 105000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture" }, async t => {
  const { computer, relay } = await agentBench(t);
  const source = await computer("aborted-source"), destination = await computer("aborted-destination");
  const { main, member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(destination.home, relay.url, 2);
  const root = "ses_lostImport";
  const chats = path.join(source.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  source.agents.seed(root, { directory: chats, messages: [{ type: "user", text: "The retained original" }] });
  const { openOneWay, Frame } = await testMail(t);
  let accepted;
  t.after(relay.intercept(Buffer.from(member.address, "base64url"), Buffer.from(main.address, "base64url"), packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const move = JSON.parse(openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 1), Buffer.from(member.key, "base64url")).payload).move;
    if (move?.op === "arrived") { accepted = move; return true; }
    return false;
  }));
  const srcProcess = source.start(), destinationBefore = destination.start();
  const [src] = await Promise.all([srcProcess.ready(), destinationBefore.ready()]);
  await until(() => {
    try { return announcedAgents(source.home)[member.key]?.features?.includes("moves.two-computers"); }
    catch { return false; }
  }, "The source did not hear from the destination", 15000);
  await readyToMove(src, root, member);
  const begun = await request(src, "POST", "kuvo/moves", { kind: "chat", id: root, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const move = begun.json.move.id;
  await until(() => accepted, "The native destination did not install its copy before interruption", 12000);
  assert.ok(hasAgentSession(destination, root));
  await destinationBefore.stop();
  // Replay the exact durable native import boundary immediately before the
  // arrived stamp. The real importer already wrote its own rollback receipt.
  const journal = path.join(destination.home, "run/moves", move + ".json");
  const interrupted = readJSON(journal);
  assert.deepEqual(interrupted.createdSessions, [root]);
  assert.deepEqual(readJSON(path.join(destination.home, "run/moves", move, "placed-carry", "placed.json")).sessions, [root]);
  interrupted.setUpSince = interrupted.setUpAt;
  delete interrupted.setUpAt;
  write(journal, JSON.stringify(interrupted));
  await destination.start().ready();
  await until(() => !hasAgentSession(destination, root), "The interrupted native copy is still on the destination", 15000);
  const proof = readJSON(path.join(destination.home, "run/moves/decisions", move + ".json"));
  assert.equal(proof.as, "dropped");
  assert.equal(proof.peer, main.key);
  await until(async () => (await request(src, "GET", "kuvo/moves/receipt?id=" + move)).json?.state === "failed",
    "The source did not receive the failed move outcome after retrying arrival", 70000);
  assert.ok(hasAgentSession(source, root));
  assert.deepEqual((await agentUsers(source, root)).map(row => row.text), ["The retained original"]);
});

test("a restarted source drives a request saved before its first check", { timeout: 45000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("requested-source"), there = await computer("requested-target");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const id = "mov_recentRequest", session = "ses_recentRequest";
  const directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { directory });
  const destination = await there.start().ready();
  assert.equal((await request(destination, "GET", "kuvo/moves")).status, 200);
  save("run/moves/" + id + ".json", {
    id, thing: session, name: "A saved request", kind: "chat", from: main.key,
    to: member.key, peer: member.key, role: "from", stage: "holding", sessions: [session],
    step: "check", started: Date.now(), wasPaused: false, tries: 0, twoComputers: true, lane: true, formatVersion: 1,
  });
  const source = await here.start().ready();
  const completed = await until(async () => {
    const reply = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
    return ["done", "failed"].includes(reply.json?.state) && reply.json;
  }, "The resident did not drive the saved request", 20000);
  assert.equal(completed.state, "done", JSON.stringify(completed));
  assert.ok(hasAgentSession(there, session));
  await until(() => !hasAgentSession(here, session), "The retired source was not removed");
});

test("a failed old offer sends only its drop and waits for the destination's receipt", {
  timeout: 95000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("failed-offer");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const session = "ses_recoverFailed", legacy = "mov_failedOffer", held = "mov_failedDrop", done = "mov_failedDone";
  for (const [id, extra] of [
    [legacy, { step: "offer", offered: true }],
    [held, { step: "drop", dropUntilAck: true, dropSince: Date.now() - 2 * 86400_000 }],
    [done, { step: "done", offered: true }],
  ]) save("run/moves/" + id + ".json", {
    id, thing: session, name: "Saved conversation", kind: "chat", from: main.key, to: member.key, peer: member.key,
    role: "from", stage: "copying", sessions: [session], failed: "It didn’t get there. Try again.",
    failedStatus: 409, started: Date.now() - 100000, ...extra,
  });
  const { sealOneWay, openOneWay, readFrame, frame, Frame } = await testMail(t);
  const secret = Buffer.alloc(32, 2), key = Buffer.from(main.key, "base64url"), address = Buffer.from(main.address, "base64url");
  const wire = relay.device(Buffer.alloc(32, 52));
  t.after(() => wire.leave());
  const sends = new Map();
  t.after(relay.intercept(address, Buffer.from(member.address, "base64url"), packet => {
    const datagram = readFrame(packet.payload);
    if (datagram?.kind !== Frame.mail) return false;
    const move = JSON.parse(openOneWay(datagram.body, secret, key).payload).move;
    if (move) sends.set(move.id, [...(sends.get(move.id) ?? []), move.op]);
    return false;
  }));
  const process = here.start();
  const resident = await process.ready();
  const journal = id => path.join(here.home, "run/moves", id + ".json");
  await until(() => fs.existsSync(path.join(here.home, "run/moves", legacy + ".outcome.json"))
    && !fs.existsSync(journal(done)), "The failed moves did not record their outcomes");
  for (const id of [legacy, held]) assert.equal(readJSON(journal(id)).step, "drop");
  await until(() => sends.has(legacy) && sends.has(held) && !fs.existsSync(journal(done)),
    () => "The restarted source did not request both failed copies' removal "
      + JSON.stringify([...sends]) + "\n" + process.log(), 78000);
  for (const id of [legacy, held]) {
    assert.ok(sends.get(id)?.length && sends.get(id).every(op => op === "drop"), JSON.stringify(sends.get(id)));
    assert.equal(readJSON(journal(id)).step, "drop");
    const outcome = await request(resident, "GET", "kuvo/moves/receipt?id=" + id);
    assert.deepEqual(outcome.json, { state: "failed", message: "It didn’t get there. Try again." });
    const message = Buffer.from(JSON.stringify({ at: Date.now(), move: { id, op: "dropped", neverSwitched: true } }));
    wire.send(address, frame(Frame.mail, 0, sealOneWay(message, secret, key).message));
    await until(() => !fs.existsSync(journal(id)), "The failed journal did not retire after the authenticated drop");
  }
  assert.equal(sends.has(done), false);
});

test("a switched move keeps the original until its backup can be written", {
  timeout: 130000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("cleanup-source"), there = await computer("cleanup-target");
  const { main, member, spare } = seedPeerSetup(here.home, relay.url, 1, 3);
  seedPeerSetup(there.home, relay.url, 2, 3);
  const session = "ses_cleanupBackup", local = "ses_waitingAtSource", directory = path.join(here.home, "chats");
  const probe = "mov_cleanupRound";
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { title: "Lead on the move", directory });
  here.agents.seed(local, { title: "Work at the source", directory });
  const codec = await testMail(t);
  const outgoing = mailBetween(relay, codec, here, there);
  const incoming = mailBetween(relay, codec, there, here);
  const third = await computer("cleanup-spare");
  seedPeerSetup(third.home, relay.url, 3, 3);
  const strangerMail = mailBetween(relay, codec, third, here);
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  // A real filesystem failure stops native backup creation, before any original is retired.
  const blockedBackup = path.join(here.home, "moved-" + session);
  const cleanupFailures = () => sourceProcess.log().split("\n").filter(line =>
    line.includes(blockedBackup) && (line.includes("Keeping the move:") || line.includes("Recovering move "))).length;
  let beforeCleanup, checked = false;
  let arrival, switchReply, permitArrival = false, permitRetirement = false;
  const stop = relay.intercept(to, from, packet => {
    const mail = incoming.read(packet);
    if (!mail) return false;
    if (mail.move?.op === "arrived" && !permitArrival) {
      arrival ??= mail.move;
      return true;
    }
    if (mail.move?.op === "switched") {
      if (beforeCleanup === undefined) {
        beforeCleanup = cleanupFailures();
        write(blockedBackup, "not a directory");
      }
      if (!permitRetirement) {
        switchReply ??= mail.move;
        return true;
      }
    }
    // (Its list goes whole, or as what changed in it.)
    return Boolean(mail.agents?.list?.some(agent => agent.session === session))
      || Boolean(mail.agentsDelta && JSON.stringify(mail.agentsDelta).includes(session));
  });
  t.after(stop);
  t.after(relay.intercept(from, to, packet => {
    const move = outgoing.read(packet)?.move;
    if (move?.op !== "check" || move.id !== probe) return false;
    checked = true;
    return true;
  }));
  const sourceProcess = here.start(), targetProcess = there.start();
  const [source] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  await readyToMove(source, session, member);
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const id = begun.json.move.id;
  const journal = path.join(here.home, "run/moves", id + ".json");
  const sendAsLead = async (mail, id, text) => {
    mail.send({ letter: { id, from: session, to: local, text, wait: false, at: Date.now() } });
    return until(async () => (await agentUsers(here, local)).find(message => message.text.endsWith("\n\n" + text)),
      "The source did not receive " + id, 15000);
  };
  await until(() => arrival, "The copy did not reach the destination", 20000);
  assert.equal(readJSON(journal).stage, "copying");
  const early = await sendAsLead(incoming, "ltr_movedLeadEarly", "Sent before ownership changed.");
  assert.ok(early.text.startsWith(`[Message from an agent on ${member.name} · unknown]`), early.text);
  permitArrival = true;
  incoming.send({ move: arrival });
  await until(() => switchReply, "The new owner did not acknowledge the switch", 12000);
  assert.equal(readJSON(journal).stage, "switching");
  const switched = await sendAsLead(incoming, "ltr_movedLeadSwitch", "Sent from the new owner.");
  assert.ok(switched.text.startsWith(`[Message from “Lead on the move” · ${session}]`), switched.text);
  const stranger = await sendAsLead(strangerMail, "ltr_movedLeadStranger", "Sent from a third computer.");
  assert.ok(stranger.text.startsWith(`[Message from an agent on ${spare.name} · unknown]`), stranger.text);
  permitRetirement = true;
  incoming.send({ move: switchReply });
  await until(() => fs.existsSync(path.join(here.home, "run/moves", id + ".outcome.json")),
    "The source did not record its cleanup outcome", 15000);
  const outcome = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
  assert.equal(outcome.status, 200, outcome.text);
  assert.equal(outcome.json.state, "done", outcome.text);
  assert.equal(outcome.json.note, "The original is retired. Kuvo will try again to clean up its files on the source computer.");
  assert.ok(hasAgentSession(here, session));
  assert.ok(hasAgentSession(there, session));
  const location = await request(source, "GET", `kuvo/sessions/${session}/location`);
  assert.equal(location.status, 200, location.text);
  assert.equal(location.json.on?.id, member.key, location.text);

  const idOfLetter = "ltr_movedLead", reply = path.join(there.home, "run/replies", idOfLetter);
  const words = "How's it going at the source?";
  const nextPrompt = "A separate question about the weather.", nextId = "msg_00000000000000000000";
  // Each tool followed by thought starts a separate saved assistant step,
  // carrying the user's prompt well past the newest transcript page.
  const tools = Array.from({ length: 40 }, (_, index) => [
    { update: { sessionUpdate: "tool_call", toolCallId: "cleanup-check-" + index, kind: "other", title: "Check fixture", status: "completed" } },
    { update: { sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "Checked." } } },
  ]).flat();
  here.agents.script(words, [{ until: "cleanup-long-reply" },
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "I started with the local records." } } },
    ...tools,
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "The checks passed." } } }]);
  here.agents.script(nextPrompt, [{ until: "cleanup-next-reply" },
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "An unrelated answer." } } }]);
  write(reply + ".alive", "");
  write(path.join(there.home, "run/outbox/sending", idOfLetter + ".json"), JSON.stringify({
    from: session, to: local, text: words, peer: main.key, wait: true, at: Date.now(),
  }));
  const sent = await until(async () => (await agentUsers(here, local)).find(message => message.text.endsWith("\n\n" + words)),
    "The moved lead's message did not reach its work at the source", 20000);
  assert.equal(sent.text, `[Message from “Lead on the move” · ${session}] (They're waiting for your reply: just answer, in your words.)\n\n` + words);
  assert.equal(readJSON(journal).stage, "finishing");
  const subsequent = await request(source, "POST", `kuvo/agents/api/session/${local}/prompt`,
    { id: nextId, text: nextPrompt, delivery: "queue" }, agentHeaders);
  assert.equal(subsequent.status, 200, subsequent.text);
  here.agents.go("cleanup-long-reply");
  const followed = await until(async () => {
    fs.utimesSync(reply + ".alive", new Date(), new Date());
    const rows = await here.agents.rows(source, local);
    return rows.some(row => row.id === nextId) && rows;
  }, "The unrelated next turn did not start after the letter", 15000);
  const promptAt = followed.findIndex(row => row.id === sent.id), nextAt = followed.findIndex(row => row.id === nextId);
  assert.ok(nextAt - promptAt > 32, "The reply crosses the transcript page boundary");
  here.agents.go("cleanup-next-reply");
  await until(async () => {
    fs.utimesSync(reply + ".alive", new Date(), new Date());
    const rows = await here.agents.rows(source, local);
    return rows.some(row => row.type === "assistant" && row.content?.some(part => part.text === "An unrelated answer."));
  }, "The unrelated next turn did not finish");
  const answer = await until(() => {
    fs.utimesSync(reply + ".alive", new Date(), new Date());
    return fs.existsSync(reply + ".json") && readJSON(reply + ".json");
  }, "The lead on the new computer did not receive its reply", 22000, 500);
  assert.deepEqual(answer, { from: local, to: session, name: "Work at the source", text: "I started with the local records.\n\nThe checks passed." });

  const pendingNote = path.join(here.home, "run/outbox/sending/ltr_cleanupNote.json");
  const note = "The work at your previous computer finished.";
  write(pendingNote, JSON.stringify({ to: session, text: note, peer: main.key, wait: false, at: Date.now(),
    note: { from: "Its sessions", words: note, delivery: "queue" } }));
  await until(() => !fs.existsSync(pendingNote), "The new owner did not confirm the note during cleanup", 16000);
  assert.equal(readJSON(journal).stage, "finishing");
  await until(async () => (await agentUsers(there, session)).some(message => message.text === note), "The note did not enter the new owner’s conversation");
  assert.equal((await agentUsers(there, session)).filter(message => message.text === note).length, 1);
  assert.ok(!(await agentUsers(here, session)).some(message => message.text === note));

  // A later saved request proves the same driver took another look at the
  // move journals. The failed backup should wait for its retry interval.
  const probeFile = path.join(here.home, "run/moves", probe + ".json");
  write(probeFile, JSON.stringify({
    formatVersion: 1, id: probe, thing: "ses_cleanupProbe", name: "Another request", kind: "chat",
    from: main.key, to: member.key, peer: member.key, role: "from", stage: "holding",
    sessions: ["ses_cleanupProbe"], step: "check", started: Date.now(), tries: 0, twoComputers: true, lane: true,
  }));
  await until(() => checked, "The source did not reach its next move round");
  assert.equal(cleanupFailures() - beforeCleanup, 1, "The next round must not immediately retry the failed backup");
  fs.unlinkSync(probeFile);
  fs.unlinkSync(blockedBackup);
  await until(() => !fs.existsSync(path.join(here.home, "run/moves", id + ".json")),
    () => "The same resident did not retry the failed backup\n" + sourceProcess.log() + "\n" + targetProcess.log(), 85000);
  assert.equal(cleanupFailures() - beforeCleanup, 1, "The next backup attempt succeeded");
  assert.equal(hasAgentSession(here, session), false);
  const backup = readJSON(path.join(here.home, "run/moves/left.json")).find(row => row.id === id);
  assert.equal(readJSON(path.join(backup.trash, "conversation", session, "session.json")).id, session);
  const final = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
  assert.equal(final.status, 200, final.text);
  assert.equal(final.json.state, "done", final.text);
  assert.equal(final.json.note, undefined, final.text);
});

test("retiring a source after a failed deletion keeps its complete backup", {
  timeout: 65000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("partly-retired-source"), there = await computer("partly-retired-destination");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const root = "ses_partlyRetired", child = "ses_partlyRetiredChild", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(root, { title: "Recover the whole chat", directory, messages: [{ type: "user", text: "Preserve the root" }] });
  here.agents.seed(child, { title: "Keep the child", directory, parent: root, messages: [{ type: "user", text: "Preserve the child" }] });
  // Hold a live writer's lock on the root only. Its child can retire, but the
  // root cannot, until the lock goes away.
  const rootLock = path.join(agentFolder(here), "." + root + ".lock");
  const { openOneWay, Frame } = await testMail(t);
  const [from, to] = [member, main].map(peer => Buffer.from(peer.address, "base64url"));
  const key = Buffer.from(member.key, "base64url"), secret = Buffer.alloc(32, 1);
  t.after(relay.intercept(from, to, packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const move = JSON.parse(openOneWay(packet.payload.subarray(5), secret, key).payload).move;
    if (move?.op === "switched" && !fs.existsSync(rootLock)) {
      write(path.join(rootLock, `owner-${process.pid}-0123456789abcdef`), "");
    }
    return false;
  }));
  const source = here.start(), target = there.start();
  const [resident] = await Promise.all([source.ready(), target.ready()]);
  await readyToMove(resident, root, member);
  const begun = await request(resident, "POST", "kuvo/moves", { kind: "chat", id: root, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const id = begun.json.move.id, route = "kuvo/moves/receipt?id=" + id;
  await until(() => fs.existsSync(path.join(here.home, "run/moves", id + ".outcome.json")),
    () => "The source did not save its failed cleanup\n" + source.log() + "\n" + target.log(), 30000);
  const cleanup = await request(resident, "GET", route);
  assert.match(cleanup.json?.note, /original is retired/i);
  // Before retiring even the first child, the source commits both the
  // complete backup and where this same backup will go after a restart.
  const held = readJSON(path.join(here.home, "run/moves", id + ".json"));
  assert.equal(held.kept, true);
  assert.equal(typeof held.trash, "string");
  assert.ok(hasAgentSession(here, root));
  assert.ok(!hasAgentSession(here, child));
  assert.ok(hasAgentSession(there, root));
  assert.ok(hasAgentSession(there, child));
  await source.stop();
  fs.rmSync(rootLock, { recursive: true });
  const restarted = here.start();
  const after = await restarted.ready();
  await moveRetired(here, id, () => restarted.log());
  assert.deepEqual(agentSessionIds(here), []);
  const backup = readJSON(path.join(here.home, "run/moves/left.json")).find(row => row.id === id);
  assert.equal(backup.trash, held.trash);
  const contents = [root, child].map(id => {
    const folder = path.join(backup.trash, "conversation", id);
    return [readJSON(path.join(folder, "session.json")).id, readJSON(path.join(folder, "messages.json"))[0].text];
  });
  assert.deepEqual(contents, [[root, "Preserve the root"], [child, "Preserve the child"]]);
  assert.equal((await request(after, "GET", route)).json.note, undefined);
});

async function moveMail(t, relay, main, remote = 2) {
  const from = Buffer.alloc(32, remote), to = Buffer.from(main.key, "base64url");
  const address = Buffer.from(main.address, "base64url");
  const sender = relay.device(Buffer.alloc(32, 50 + remote));
  t.after(() => sender.leave());
  const { sealOneWay, openOneWay, readFrame, frame, Frame } = await testMail(t);
  const receive = async () => {
    const datagram = readFrame((await sender.next(20000)).subarray(17));
    return datagram?.kind === Frame.mail && JSON.parse(openOneWay(datagram.body, from, to).payload);
  };
  let welcomed = false;
  return async (movement, expectReply = true) => {
    if (!welcomed) {
      await until(async () => (await receive())?.agents, "The destination did not announce itself to the peer", 15000);
      welcomed = true;
    }
    const { message } = sealOneWay(Buffer.from(JSON.stringify({ formatVersion: 1, at: Date.now(), move: movement })), from, to);
    sender.send(address, frame(Frame.mail, 0, message));
    if (!expectReply) return;
    return until(async () => {
      const answer = (await receive())?.move;
      return answer?.id === movement.id && (expectReply === true || answer.op === expectReply) && answer;
    }, () => "The destination never answered " + movement.id, 20000);
  };
}

test("a destination reports the same held copy and refuses an unknown arrival", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("arrival-query");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const id = "mov_recordedArrival", unknown = "mov_unknownArrival";
  const session = "ses_recordedArrival", hash = "A".repeat(43);
  const older = "mov_olderSwitch";
  const { openOneWay, Frame } = await testMail(t);
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  const unknownReplies = [];
  t.after(relay.intercept(from, to, packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const move = JSON.parse(openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 2),
      Buffer.from(main.key, "base64url")).payload).move;
    if (move?.id === unknown) unknownReplies.push(move.op);
    return false;
  }));
  save("run/moves/ended.json", { [older]: { as: "switched", at: Date.now() - 8 * 86400_000, peer: member.key } });
  save("run/moves/" + id + ".json", {
    formatVersion: 1, id, thing: session, name: "Notes", kind: "chat", from: member.key,
    to: main.key, peer: member.key, role: "to", stage: "copying", sessions: [session],
    started: Date.now(), safeSwitch: true, twoComputers: true, complete: true, setUpAt: Date.now(),
    generation: 1, hash, verifyPayloads: true, payloads: { sessions: [], queue: [] },
  });
  here.engine.sessions.push(sessionOf({ id: session, directory: path.join(here.home, "chats") }));
  await here.start().ready();
  assert.deepEqual(await ask({ op: "arrive", id, generation: 1, hash }),
    { op: "arrived", id, generation: 1, hash, verifiedPayloads: true });
  const refused = await ask({ op: "arrive", id: unknown, generation: 1, hash });
  assert.equal(refused.op, "failed");
  assert.equal(refused.generation, 1);
  assert.equal(refused.hash, hash);
  await ask({ op: "switch", id: unknown, generation: 1, hash, safeSwitch: true }, false);
  await ask({ op: "drop", id: unknown, generation: 1, hash }, false);
  await ask({ op: "decision?", id: unknown, generation: 1, hash }, false);
  assert.deepEqual(await ask({ op: "switch", id: older, safeSwitch: true }),
    { op: "switched", id: older });
  assert.deepEqual(unknownReplies, ["failed"]);
});

test("a drop receipt cannot release an older switch in a managed setup", {
  timeout: 35000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("legacy-switch-fence");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const session = "ses_oldSwitch", id = "mov_oldSwitch";
  write(path.join(here.home, "wakes", session, "paused"), "moving:" + id);
  here.engine.sessions.push(sessionOf({ id: session, directory: path.join(here.home, "chats") }));
  const now = Date.now();
  save("run/moves/" + id + ".json", {
    id, thing: session, name: "Held legacy move", kind: "chat", from: main.key, to: member.key,
    peer: member.key, role: "from", stage: "switching", step: "switch", sessions: [session],
    started: now, switchSince: now, sentAt: now, safeSwitch: true,
  });
  const resident = await here.start().ready();
  await ask({ op: "dropped", id, neverSwitched: true }, false);
  const ready = await ask({ op: "check", id: "mov_checkpointBarrier", kind: "chat", name: "A separate check" }, "checked");
  assert.equal(ready.op, "checked");
  const receipt = await request(resident, "GET", "kuvo/moves/receipt?id=" + id);
  assert.equal(receipt.json?.state, "moving", receipt.text);
  assert.equal(wakesOf(here.home, session).hold, "moving:" + id);
});

test("a dropped copy stays held through a storage failure and a late switch", {
  timeout: 65000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("held-drop");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const id = "mov_droppedCopy", session = "ses_droppedCopy", hash = "A".repeat(43), generation = 1;
  const journal = "run/moves/" + id + ".json";
  const folder = path.join(here.home, "wakes", session);
  write(path.join(folder, "paused"), "moving:" + id);
  here.agents.seed(session, { directory: path.join(here.home, "chats") });
  const placed = path.join(here.home, "run/moves", id, "placed-carry", "placed.json");
  write(placed, JSON.stringify({ sessions: [session], files: [] }));
  const blockedLease = path.join(agentFolder(here), ".transcript-readers", session);
  fs.mkdirSync(blockedLease, { recursive: true });
  save(journal, {
    formatVersion: 1, id, thing: session, name: "Held copy", kind: "chat", from: member.key,
    to: main.key, peer: member.key, role: "to", stage: "copying", sessions: [session],
    started: Date.now(), safeSwitch: true, twoComputers: true, complete: true, setUpAt: Date.now(),
    generation, hash, createdSessions: [session], placed: true, folder, lane: true,
  });
  const process = here.start(), resident = await process.ready();
  const drop = { op: "drop", id, generation, hash };
  const proof = await ask(drop);
  assert.equal(proof.op, "dropped");
  assert.equal(proof.neverSwitched, true);
  await until(() => process.log().includes("Is a directory") || process.log().includes("Access is denied"),
    () => "The destination did not attempt the obstructed native retirement: " + process.log());
  assert.ok(hasAgentSession(here, session));
  const list = await request(resident, "GET", "kuvo/moves");
  assert.equal(list.status, 200, list.text);
  assert.deepEqual(list.json.moves, []);
  assert.ok(list.json.away.includes(session));
  assert.equal(wakesOf(here.home, session).hold, "moving:" + id);
  assert.deepEqual(await ask({ ...drop, op: "switch", safeSwitch: true }), proof);
  const offer = { ...drop, op: "offer", kind: "chat", thing: session, name: "Held copy",
    size: 30000, safeSwitch: true, twoComputers: true, lane: true };
  const repeated = await ask(offer);
  assert.equal(repeated.op, "refused");
  assert.equal(repeated.message, `An earlier copy of Held copy on ${member.name} couldn’t be let go of yet. Try again in a moment.`);
  const retry = "mov_reofferedCopy";
  const refused = await ask({ ...offer, id: retry });
  assert.equal(refused.op, "refused");
  assert.equal(refused.message, `An earlier copy of Held copy on ${main.name} couldn’t be let go of yet. Try again in a moment.`);
  assert.equal(fs.existsSync(path.join(here.home, "run/moves", retry + ".json")), false);
  const blocked = await request(resident, "POST", "kuvo/agents/api/session/" + session + "/prompt", { id: "msg_stayHeld", text: "Stay held." }, agentHeaders);
  assert.equal(blocked.status, 409, blocked.text);
  fs.rmdirSync(blockedLease);
  const admitted = await ask({ ...offer, id: retry });
  assert.equal(admitted.op, "ready", JSON.stringify(admitted));
  await until(() => !fs.existsSync(path.join(here.home, journal)) && !wakesOf(here.home, session).there,
    () => "The destination did not clean up the rejected copy\n" + process.log());
  assert.equal(hasAgentSession(here, session), false);
  assert.deepEqual(await ask(drop), proof);
  assert.equal((await ask({ ...drop, id: retry })).op, "dropped");
});

test("a drop waits for a destination import that has already started", {
  timeout: 50000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("drop-during-import"), source = await computer("drop-import-source");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(source.home, relay.url, 2);
  const session = "ses_duringImport";
  source.agents.seed(session, {
    directory: path.join(source.home, "chats"), title: "Importing chat",
    messages: [{ type: "user", text: "Keep the original" }],
  });
  const codec = await testMail(t);
  const outgoing = mailBetween(relay, codec, here, source);
  const incoming = mailBetween(relay, codec, source, here);
  const a = Buffer.from(main.address, "base64url"), b = Buffer.from(member.address, "base64url");
  let binding, released = false, tooSoon = false, working = false, arrived = false;
  const proofs = [];
  t.after(relay.intercept(a, b, packet => {
    const move = outgoing.read(packet)?.move;
    if (move?.op === "working") {
      working = true;
      binding = { id: move.id, generation: move.generation, hash: move.hash };
    }
    if (binding && move?.id === binding.id && move.op === "arrived") {
      arrived = true;
      return true; // the source must not send switch while the import is being dropped
    }
    if (binding && move?.id === binding.id && move.op === "dropped") {
      if (!released || !arrived) tooSoon = true;
      proofs.push(move);
      return true;
    }
    return false;
  }));
  const process = here.start(), sourceProcess = source.start();
  const [resident, src] = await Promise.all([process.ready(), sourceProcess.ready()]);
  await readyToMove(src, session, main);
  const begun = await request(src, "POST", "kuvo/moves", { kind: "chat", id: session, to: main.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  await until(() => working && binding, "The destination did not start importing");
  assert.equal(binding.id, begun.json.move.id);
  const held = await until(async () => {
    const reply = await request(resident, "GET", "kuvo/moves");
    return reply.json?.away?.includes(session) && reply;
  }, "The native import did not hold its conversation");
  assert.ok(held.json.away.includes(session));
  const ask = op => incoming.send({ move: { ...binding, op, ...(op === "switch" ? { safeSwitch: true } : {}) } });
  released = true;
  ask("drop");
  const proof = await until(() => proofs[0], "The destination did not prove its copy was dropped");
  assert.equal(tooSoon, false);
  assert.equal(proof.neverSwitched, true);
  const journal = path.join(here.home, "run/moves", binding.id + ".json");
  await until(() => !hasAgentSession(here, session) && !fs.existsSync(journal),
    () => "The destination did not remove its interrupted copy\n"
      + JSON.stringify(fs.existsSync(journal) ? readJSON(journal) : null) + "\n" + process.log(), 22000);
  assert.ok(hasAgentSession(source, session));
  ask("switch");
  await until(() => proofs.length >= 2, "The destination did not answer the late switch");
  assert.deepEqual(proofs[1], proof);
});

test("a second computer cannot take over a held incoming move", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("contended-copy");
  const { main, member, spare } = seedPeerSetup(here.home, relay.url, 1, 3);
  const ask = await moveMail(t, relay, main), other = await moveMail(t, relay, main, 3);
  await here.start().ready();
  const id = "mov_contendedCopy", next = "mov_contendingCopy", session = "ses_contendedCopy";
  const hash = "A".repeat(43);
  const offer = { op: "offer", id, generation: 1, hash, kind: "chat", thing: session, name: "Notes",
    size: 30000, safeSwitch: true, twoComputers: true, lane: true };
  const first = await ask({ ...offer, from: member.key });
  assert.equal(first.op, "ready", JSON.stringify(first));
  const journal = path.join(here.home, "run/moves", id + ".json");
  for (const conflicting of [id, next]) {
    const response = await other({ ...offer, id: conflicting, from: spare.key });
    assert.equal(response.op, "refused");
    assert.equal(response.message, "It’s moving to another computer. Try again once it’s there.");
    assert.equal(readJSON(journal).peer, member.key);
  }
  assert.equal(fs.existsSync(path.join(here.home, "run/moves", next + ".json")), false);
  assert.equal((await ask({ op: "drop", id, generation: 1, hash })).op, "dropped");
  await until(() => !fs.existsSync(journal), "The first computer's copy did not retire");
  assert.equal((await other({ ...offer, id: next, from: spare.key })).op, "ready");
  assert.equal(readJSON(path.join(here.home, "run/moves", next + ".json")).peer, spare.key);
  assert.equal(agentSessionIds(here).length, 0);

  const local = "ses_alreadyHere", overwrite = "mov_localOverwrite";
  here.agents.seed(local, { title: "Local original", directory: path.join(here.home, "chats"), window: 1000000 });
  const kept = readJSON(path.join(agentFolder(here), local, "session.json"));
  const refused = await other({ ...offer, from: spare.key, id: overwrite, thing: local });
  assert.equal(refused.op, "refused");
  assert.equal(refused.message, `Notes is on ${main.name} already.`);
  assert.equal(fs.existsSync(path.join(here.home, "run/moves", overwrite + ".json")), false);
  assert.deepEqual(agentSessionIds(here), [local]);
  assert.deepEqual(readJSON(path.join(agentFolder(here), local, "session.json")), kept);
});

// Portable move files as carried by a coding-agent conversation. The digest
// binds the transcript and family headers, just as on the sending computer.
function portableMoveBundle(folder, thing, tree, { name = "Notes", wake = false, queues } = {}) {
  const entries = ["move.json", "carry/carry.json"], records = [], said = [];
  const sessions = tree.map(({ id, parentID, title = id, messages = [] }) => {
    const root = "sessions/" + id, folderPath = path.join(folder, "carry", root);
    const header = { id, title, ...(parentID ? { parentID } : {}), location: { directory: folder }, time: { created: 1, updated: 1 } };
    const transcript = Buffer.from(JSON.stringify(messages));
    write(path.join(folderPath, "session.json"), JSON.stringify(header));
    write(path.join(folderPath, "agent.json"), "{}");
    write(path.join(folderPath, "messages.json"), transcript);
    for (const file of ["session.json", "agent.json", "messages.json"]) entries.push("carry/" + root + "/" + file);
    records.push({ path: root + "/messages.json", size: transcript.length, sha256: createHash("sha256").update(transcript).digest("hex") });
    said.push(JSON.stringify([id, title, null, null]));
    return { id, ...(parentID ? { parentID } : {}) };
  });
  const digest = createHash("sha256");
  for (const file of records) digest.update(`r ${file.path} ${file.size} ${file.sha256}\n`);
  for (const line of said) digest.update(`s ${line}\n`);
  write(path.join(folder, "carry/carry.json"), JSON.stringify({ root: thing, sessions, records, lanes: [], digest: digest.digest("base64url") }));
  write(path.join(folder, "move.json"), JSON.stringify({
    formatVersion: 1, kind: "chat", thing, name, exports: [],
    lane: { root: thing, sessions: sessions.map(row => row.id) },
    ...(wake ? { folder: thing } : {}), ...(queues ? { queues } : {}),
  }));
  if (wake) {
    write(path.join(folder, thing, "wakes", "4102444800-Later1"), "Later");
    entries.push(thing);
  }
  const archive = path.join(folder, "copy.tgz");
  const packed = spawnSync("tar", ["-czf", archive, "-C", folder, ...entries], { encoding: "utf8", timeout: 5000 });
  assert.equal(packed.status, 0, packed.stderr);
  return fs.readFileSync(archive);
}

test("incoming bundles keep independent conversations and import a repeated part only once", {
  timeout: 50000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("owned-import");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const local = "ses_importIndependent", directory = path.join(here.home, "chats");
  here.agents.seed(local, { title: "Original chat", directory, window: 1000000, permissions: askFirst });
  const original = fs.readFileSync(path.join(agentFolder(here), local, "session.json"));
  const resident = await here.start().ready();
  await until(async () => (await request(resident, "GET", "kuvo/agents/api/session/" + local)).status === 200,
    "The original conversation did not become ready");
  const records = scratch();
  t.after(() => fs.rmSync(records, { recursive: true, force: true }));
  const cases = [
    ["mov_claimLocal", "ses_claimLocal", [{ id: "ses_claimLocal" }, { id: local, parentID: "ses_claimLocal" }]],
    ["mov_wrongRoot", "ses_wrongRoot", [{ id: "ses_notTheRoot" }]],
    ["mov_badAncestor", "ses_badAncestor", [{ id: "ses_badAncestor" }, { id: "ses_unrelatedChild", parentID: local }]],
    ["mov_badCycle", "ses_badCycle", [{ id: "ses_badCycle", parentID: "ses_cycleChild" },
      { id: "ses_cycleChild", parentID: "ses_badCycle" }]],
  ];
  async function offer(id, thing, tree, wake = false, queues) {
    const name = "Notes";
    const folder = path.join(records, id);
    const bundle = portableMoveBundle(folder, thing, tree, { name, wake, queues });
    assert.ok(bundle.length < 30000);
    const identity = { id, hash: createHash("sha256").update(bundle).digest("base64url"), generation: 1 };
    assert.equal((await ask({ ...identity, op: "offer", from: member.key, kind: "chat", thing, name,
      size: bundle.length, safeSwitch: true, twoComputers: true, lane: true })).op, "ready");
    return { identity, part: { ...identity, op: "part", i: 0, of: 1, d: bundle.toString("base64url") } };
  }
  const assertOriginal = () => assert.deepEqual(fs.readFileSync(path.join(agentFolder(here), local, "session.json")), original);
  for (const [id, thing, tree] of cases) {
    const { identity, part } = await offer(id, thing, tree);
    assert.equal((await ask(part)).op, "got");
    const failed = await ask({ ...identity, op: "arrive" }, "failed");
    assert.equal(failed.op, "failed", JSON.stringify(failed));
    assert.deepEqual(agentSessionIds(here), [local]);
    assertOriginal();
  }
  for (const fault of ["lookup", "conflict", "lateQueue"]) {
    const root = "ses_root" + fault, child = "ses_child" + fault;
    const childFolder = path.join(agentFolder(here), child);
    const childHeader = path.join(childFolder, "session.json");
    let originalChild;
    if (fault !== "lateQueue") {
      here.agents.seed(child, { title: "An independent conversation", directory });
      originalChild = fs.readFileSync(childHeader);
      write(path.join(childFolder, "independent.txt"), "Keep these independent files.");
      if (fault === "lookup") write(childHeader, "not a readable header");
      else fs.unlinkSync(childHeader); // address lookup sees no header, but the directory is independently owned
    }
    // The native carrier verifies its entire family before writing. An
    // invalid carried queue, checked after placement, exercises rollback of
    // both newly installed records rather than a retired HTTP import reply.
    const queues = fault === "lateQueue" ? { [child]: { paused: true, held: ["msg_missing"], waiting: [] } } : undefined;
    const { identity, part } = await offer("mov_import" + fault, root, [{ id: root }, { id: child, parentID: root }], true, queues);
    assert.equal((await ask(part, "got")).op, "got");
    const failed = await ask({ ...identity, op: "arrive" }, "failed");
    assert.equal(failed.op, "failed", fault);
    await until(() => !fs.existsSync(path.join(here.home, "run/moves", identity.id + ".json")),
      "The destination did not clean up after " + fault);
    assert.equal(wakesOf(here.home, root).there, false);
    assert.ok(!fs.existsSync(path.join(agentFolder(here), root)));
    if (fault !== "lateQueue") {
      assert.equal(fs.readFileSync(path.join(childFolder, "independent.txt"), "utf8"), "Keep these independent files.");
      if (fault === "lookup") assert.equal(fs.readFileSync(childHeader, "utf8"), "not a readable header");
      else assert.ok(!fs.existsSync(childHeader));
      write(childHeader, originalChild);
      assert.deepEqual(fs.readFileSync(childHeader), originalChild);
      assert.deepEqual(agentSessionIds(here).sort(), [local, child].sort());
      fs.rmSync(childFolder, { recursive: true });
    } else {
      assert.ok(!fs.existsSync(childFolder));
    }
    assert.deepEqual(agentSessionIds(here), [local]);
    assertOriginal();
  }
  const moved = "ses_duplicatePart";
  const { identity, part } = await offer("mov_duplicatePart", moved, [{ id: moved }]);
  const placed = path.join(here.home, "run/moves", identity.id, "placed-carry", "placed.json");
  const movedFolder = path.join(agentFolder(here), moved);
  const header = () => fs.readFileSync(path.join(movedFolder, "session.json"));
  await ask(part, false);
  assert.equal((await ask(part, "got")).op, "got");
  assert.equal((await ask({ ...identity, op: "arrive" }, "arrived")).op, "arrived");
  assert.deepEqual(readJSON(placed).sessions, [moved]);
  const kept = header();
  assert.ok((await request(resident, "GET", "kuvo/moves")).json.away.includes(moved));
  const switching = { ...identity, op: "switch", safeSwitch: true };
  const switched = await ask(switching, "switched");
  await ask(part, false);
  assert.deepEqual(await ask(switching, "switched"), switched);
  assert.deepEqual(agentSessionIds(here).sort(), [local, moved].sort());
  assert.deepEqual(header(), kept);
  assertOriginal();
  assert.ok(!(await request(resident, "GET", "kuvo/moves")).json.away.includes(moved));
});

test("a source can replace its partial offer but must explicitly drop a complete copy", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("replaced-offer");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const session = "ses_replacedOffer", thing = session, name = "Offered conversation";
  const hash = "A".repeat(43), generation = 1;
  const movement = id => ({ id, hash, generation });
  const offer = (id, size = 60000, bound = hash) => ({ ...movement(id), hash: bound, op: "offer", from: member.key,
    kind: "chat", thing, name, size, safeSwitch: true, twoComputers: true, lane: true });
  await here.start().ready();

  const initial = "mov_partialOriginal", newer = "mov_newOffer";
  assert.equal((await ask(offer(initial))).op, "ready");
  assert.equal((await ask({ ...movement(initial), op: "part", i: 0, of: 2,
    d: Buffer.alloc(30000).toString("base64url") }, "got")).op, "got");
  const next = await ask(offer(newer));
  assert.equal(next.op, "ready", JSON.stringify(next));
  assert.equal((await ask({ ...movement(initial), op: "drop" }, "dropped")).neverSwitched, true);
  assert.equal((await ask({ ...movement(newer), op: "drop" }, "dropped")).op, "dropped");

  const files = scratch();
  t.after(() => fs.rmSync(files, { recursive: true, force: true }));
  const data = portableMoveBundle(files, thing, [{ id: session }], { name });
  const verified = createHash("sha256").update(data).digest("base64url");
  const complete = "mov_completeOriginal", replacement = "mov_completeReplacement";
  const current = { id: complete, generation, hash: verified };
  assert.equal((await ask(offer(complete, data.length, verified))).op, "ready");
  assert.equal((await ask({ ...current, op: "part", i: 0, of: 1, d: data.toString("base64url") }, "got")).op, "got");
  assert.equal((await ask({ ...current, op: "arrive" }, "arrived")).op, "arrived");
  assert.equal((await ask(offer(replacement))).op, "refused");
  assert.ok(hasAgentSession(here, session));
  assert.equal((await ask({ ...current, op: "drop" }, "dropped")).neverSwitched, true);
  assert.equal((await ask(offer(replacement))).op, "ready");
  assert.ok(!hasAgentSession(here, session));
});

test("incoming archive links cannot touch files outside the move", {
  timeout: 55000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("archive-links");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  await here.start().ready();
  const retained = path.join(here.home, "private-chat.txt");
  write(retained, "PRIVATE-ef3e retained here");

  // Encode a small ustar archive without requiring permission to make links on the test host.
  const tar = entries => {
    const blocks = entries.flatMap(([name, type, content]) => {
      const data = Buffer.from(type === "0" ? content : "");
      const header = Buffer.alloc(512);
      header.write(name, 0, 100);
      header.write("0000700", 100);
      header.write(data.length.toString(8).padStart(11, "0"), 124);
      header.fill(0x20, 148, 156);
      header.write(type, 156);
      if (type === "2") header.write(content, 157, 100);
      header.write("ustar\0", 257);
      header.write("00", 263);
      header.write([...header].reduce((a, b) => a + b, 0).toString(8).padStart(6, "0") + "\0 ", 148);
      const padded = Buffer.alloc(Math.ceil(data.length / 512) * 512);
      data.copy(padded);
      return [header, padded];
    });
    return gzipSync(Buffer.concat([...blocks, Buffer.alloc(1024)]));
  };
  const manifest = session => JSON.stringify({
    formatVersion: 1, kind: "chat", thing: session, name: "Notes", folder: session,
    exports: [], lane: { root: session, sessions: [session] },
  });
  const cases = [
    ["ManifestLink", () => [["move.json", "2", retained]], /isn’t a move/],
    ["FolderLink", session => [["move.json", "0", manifest(session)], [session, "2", here.home]], /link/],
    ["OutsideLink", session => [["move.json", "0", manifest(session)], [session, "5", ""],
      [session + "/outside", "2", "../../private-chat.txt"]], /link/],
    ["ChainedLink", session => [["move.json", "0", manifest(session)], [session, "5", ""],
      [session + "/d", "5", ""], [session + "/e", "5", ""], [session + "/e/notes.txt", "0", "Notes"],
      [session + "/d/L", "2", "../e"], [session + "/A", "2", "d/L/../../move.json"]], /link/],
  ];
  for (const [label, entries, reason] of cases) {
    const session = "ses_" + label;
    // Supply the current companion-file marker; this fixture tests the existing wake-folder checks.
    const bytes = tar([...entries(session), ["carry/carry.json", "0", "{}"]]);
    const identity = { id: "mov_" + label, generation: 1, hash: createHash("sha256").update(bytes).digest("base64url") };
    assert.equal((await ask({ ...identity, op: "offer", from: member.key, kind: "chat",
      thing: session, name: "Notes", size: bytes.length, safeSwitch: true, twoComputers: true, lane: true })).op, "ready");
    assert.equal((await ask({ ...identity, op: "part", i: 0, of: 1, d: bytes.toString("base64url") }, "got")).op, "got");
    const failed = await ask({ ...identity, op: "arrive" }, "failed");
    assert.match(failed.message, reason, label);
    assert.doesNotMatch(failed.message, /PRIVATE-ef3e/);
    assert.equal(fs.readFileSync(retained, "utf8"), "PRIVATE-ef3e retained here");
    assert.ok(!hasAgentSession(here, session));
    assert.ok(!wakesOf(here.home, session).there);
  }
});

test("the week-long cleanup warning dates from the drop and keeps the copy held", {
  timeout: 40000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("expired-drop");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const starting = Date.now() - 8 * 86400000, generation = 1, hash = "A".repeat(43);
  const stuck = "ses_stuckDrop", fresh = "ses_freshDrop";
  for (const [session, id, name, dropSince] of [
    [stuck, "mov_stuckDrop", "Week-old cleanup", starting],
    [fresh, "mov_freshDrop", "New cleanup", Date.now()],
  ]) {
    here.agents.seed(session, { directory: path.join(here.home, "chats") });
    const placed = path.join(here.home, "run/moves", id, "placed-carry", "placed.json");
    write(placed, JSON.stringify({ sessions: [session], files: [] }));
    // A crash left the real native placement receipt; an obstructed lease
    // directory means retirement cannot obtain exclusive transcript access.
    fs.mkdirSync(path.join(agentFolder(here), ".transcript-readers", session), { recursive: true });
    save("run/moves/" + id + ".json", {
      formatVersion: 1, id, thing: session, name, kind: "chat", from: member.key, to: main.key,
      peer: member.key, role: "to", stage: "copying", sessions: [session], createdSessions: [session],
      started: starting, dropSince, complete: true, setUpAt: starting, dropping: true, safeSwitch: true,
      twoComputers: true, generation, hash, lane: true,
    });
  }
  const process = here.start(), resident = await process.ready();
  const warning = /a copy of Week-old cleanup that came here couldn’t be let go of in a week/g;
  await until(() => process.log().match(warning)?.length, () => "The old drop did not report its warning\n" + process.log(), 12000);
  const listing = await request(resident, "GET", "kuvo/moves");
  assert.deepEqual([...listing.json.away].sort(), [fresh, stuck].sort());
  assert.deepEqual(listing.json.moves, []);
  assert.ok(!process.log().includes("a copy of New cleanup"));
  assert.equal(process.log().match(warning).length, 1);
  for (const session of [stuck, fresh]) fs.rmdirSync(path.join(agentFolder(here), ".transcript-readers", session));
  for (const id of ["mov_stuckDrop", "mov_freshDrop"]) {
    assert.equal((await ask({ op: "drop", id, generation, hash })).op, "dropped");
  }
  await until(() => agentSessionIds(here).length === 0, "The held copies were not removed once retirement recovered");
  assert.equal(process.log().match(warning).length, 1);
});

test("a retired backup waits for its new owner's first run and any move back", {
  timeout: 50000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("retired-backup");
  const { main, member, save } = seedPeerSetup(here.home, relay.url, 1, 3);
  const owner = await moveMail(t, relay, main), other = await moveMail(t, relay, main, 3);
  const old = "mov_retiredBackup", session = "ses_returningBackup";
  const recent = "mov_recentBackup", recentSession = "ses_recentBackup";
  const at = Date.now() - 8 * 86_400_000, recentAt = Date.now() - 86_400_000;
  const backup = (id, thing, at) => {
    const trash = path.join(here.home, "trash", id, thing);
    write(path.join(trash, "conversation.json"), "[]");
    return { id, thing, to: member.key, kind: "chat", sessions: [thing], at, trash };
  };
  const saved = backup(old, session, at), fresh = backup(recent, recentSession, recentAt);
  const left = "run/moves/left.json";
  save(left, [saved, fresh]);
  const rows = () => readJSON(path.join(here.home, left));
  const processBox = here.start();
  const resident = await processBox.ready();
  await other({ id: old, op: "ran", at }, false);
  assert.equal((await other({ id: "mov_unrelatedCheck", op: "arrive", generation: 1, hash: "A".repeat(43) })).op, "failed");
  assert.equal(rows().find(row => row.id === old).ranAt, undefined);
  assert.ok(fs.existsSync(saved.trash), "Another computer cannot start the backup's expiry");

  const move = { id: "mov_returningBackup", generation: 1, hash: Buffer.alloc(32, 1).toString("base64url") };
  const offer = { ...move, op: "offer", kind: "chat", thing: session, name: "Returning chat",
    size: 30000, safeSwitch: true, twoComputers: true, lane: true };
  const offered = await owner(offer);
  assert.equal(offered.op, "ready", JSON.stringify(offered));
  await owner({ id: old, op: "ran", at }, false);
  await owner({ id: recent, op: "ran", at }, false);
  await until(() => rows().every(row => row.ranAt !== undefined), "The source did not learn that the chats ran");
  assert.equal(rows().find(row => row.id === recent).ranAt, recentAt, "A first run cannot predate the move");
  assert.ok(fs.existsSync(saved.trash), "A move back still needs the old backup");
  const blockDeletion = process.platform !== "win32" && process.getuid() !== 0;
  const container = path.dirname(saved.trash);
  if (blockDeletion) fs.chmodSync(container, 0o500);
  try {
    assert.equal((await owner({ ...move, op: "drop" })).op, "dropped");
    if (blockDeletion) {
      await until(() => /Permission denied|EACCES/.test(processBox.log()),
        () => "The source did not attempt to remove the expired backup\n" + processBox.log());
      assert.ok(rows().some(row => row.id === old), "A failed deletion leaves a record to retry");
    }
  } finally {
    if (blockDeletion) fs.chmodSync(container, 0o700);
  }
  await until(() => !fs.existsSync(saved.trash) && !rows().some(row => row.id === old),
    "An expired backup was not removed after the move back was dropped");
  assert.ok(fs.existsSync(fresh.trash), "The backup remains until a week after its first run");
});

test("a destination reports its first local reply after the carried transcript", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("first-run");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const at = Date.now() - 3600_000;
  const id = "mov_firstRun", session = "ses_importedFirstRun", gone = "mov_firstRunGone";
  save("run/moves/ended.json", {
    [id]: { as: "switched", peer: member.key, at, last: "msg_carriedLast" },
    [gone]: { as: "switched", peer: member.key, at },
  });
  const message = (id, type, created) => ({ id, type, time: { created },
    ...(type === "assistant" ? { content: [{ type: "text", text: id }] } : { text: id }) });
  here.agents.seed(session, { directory: path.join(here.home, "chats"),
    messages: [message("msg_carriedLast", "assistant", at + 5_000_000)] });
  const resident = await here.start().ready();
  const askRun = { op: "ran?", id, session, lane: true };
  // A following request drains the first query without a ran reply.
  let premature = false;
  const { openOneWay, Frame } = await testMail(t);
  t.after(relay.intercept(Buffer.from(main.address, "base64url"), Buffer.from(member.address, "base64url"), packet => {
    if (packet.payload[0] === Frame.mail) {
      const move = JSON.parse(openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 2), Buffer.from(main.key, "base64url")).payload).move;
      if (move?.op === "ran" && move.id === id) premature = true;
    }
    return false;
  }));
  await ask(askRun, false);
  assert.equal((await ask({ op: "arrive", id: "mov_firstRunBarrier", generation: 1, hash: "A".repeat(43) })).op, "failed");
  assert.equal(premature, false, "A carried reply must not start the retention clock");
  const rows = [message("msg_localQuestion", "user", at + 50), message("msg_localFirst", "assistant", at + 100),
    message("msg_localSecond", "assistant", at + 500)];
  // (The carried conversation is seeded as one array, as an earlier release kept it: its first read
  // takes it into the transcript database, where the replies made here go.)
  const read = await request(resident, "GET", `kuvo/agents/api/session/${session}/message?order=asc`, undefined, agentHeaders);
  assert.equal(read.status, 200, read.text);
  const db = new DatabaseSync(path.join(agentFolder(here), session, "messages-v1.sqlite"));
  try {
    db.exec("PRAGMA busy_timeout=5000");
    const add = db.prepare("INSERT INTO message(position,id,body) SELECT coalesce(max(position),0)+1,?,? FROM message");
    for (const row of rows) add.run(row.id, JSON.stringify(row));
  } finally { db.close(); }
  assert.deepEqual(await ask(askRun), { id, op: "ran", at: at + 100 });
  const checkedAt = Date.now();
  const absent = await ask({ op: "ran?", id: gone, session: "ses_absentFirstRun", lane: true });
  assert.equal(absent.op, "ran");
  assert.ok(absent.at >= checkedAt, "A conversation that no longer lives here starts the retention clock");
});

test("a partial copy that never reached the engine can be dropped with the engine down", {
  timeout: 35000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("bare-copy");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const identity = { id: "mov_bareCopy", generation: 1, hash: "A".repeat(43) };
  const folder = path.join(here.home, "run/moves", identity.id);
  save("run/moves/" + identity.id + ".json", {
    ...identity, thing: "ses_bareCopy", name: "Notes", kind: "chat", from: member.key, to: main.key,
    peer: member.key, role: "to", stage: "copying", sessions: [], started: Date.now(), safeSwitch: true,
    size: 20, sent: 0,
  });
  write(path.join(folder, "bundle.tgz"), "an unfinished copy");
  here.engine.refuseActive = true;
  const resident = await here.start().ready();
  const answer = await ask({ ...identity, op: "drop" });
  assert.deepEqual(answer, { ...identity, op: "dropped", neverSwitched: true });
  await until(() => !fs.existsSync(folder), "The destination kept its unfinished copy");
  const after = await request(resident, "GET", "kuvo/moves");
  assert.deepEqual(after.json.moves, []);
  assert.deepEqual(after.json.away, []);
  assert.equal(here.engine.sessions.length, 0);
});

test("an expired partial copy is discarded without making a conversation", {
  timeout: 35000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("expired-copy");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const id = "mov_expiredCopy", session = "ses_expiredCopy", hash = "A".repeat(43), generation = 1;
  const journal = "run/moves/" + id + ".json";
  save(journal, {
    formatVersion: 1, id, thing: session, name: "Partial copy", kind: "chat", from: member.key,
    to: main.key, peer: member.key, role: "to", stage: "copying", sessions: [],
    started: Date.now() - 8 * 86400000, safeSwitch: true, twoComputers: true,
    generation, hash, size: 60000, sent: 30000, createdSessions: [],
  });
  const ready = "mov_waitingForSwitch";
  save("run/moves/" + ready + ".json", {
    formatVersion: 1, id: ready, thing: "ses_waitingForSwitch", name: "Ready copy", kind: "chat",
    from: member.key, to: main.key, peer: member.key, role: "to", stage: "copying", sessions: ["ses_waitingForSwitch"],
    started: Date.now() - 8 * 86400000, safeSwitch: true, twoComputers: true,
    generation, hash, size: 30000, sent: 30000, complete: true, setUpAt: Date.now() - 8 * 86400000,
  });
  const resident = here.start();
  await resident.ready();
  await until(() => !fs.existsSync(path.join(here.home, journal)),
    () => "The destination kept the expired partial copy\n" + resident.log());
  assert.equal(here.engine.sessions.length, 0);
  assert.deepEqual(await ask({ op: "decision?", id, generation, hash }),
    { op: "dropped", id, generation, hash, neverSwitched: true });
  assert.equal((await ask({ op: "arrive", id: ready, generation, hash })).op, "arrived");
});

test("a destination refuses an oversized offer before creating a copy", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("oversized-offer");
  const { main } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  const resident = await here.start().ready();
  const id = "mov_oversizedOffer", hash = "A".repeat(43);
  const movement = { op: "offer", id, generation: 1, hash, kind: "chat", thing: "ses_bigVideos",
    name: "“Videos”", size: 1_000_000_001, safeSwitch: true, twoComputers: true };
  const refused = await ask(movement);
  assert.deepEqual(refused, { op: "refused", id, generation: 1, hash,
    message: "“Videos” is more than 1 GB, too big to move to another computer, so it stays where it is." });
  const list = await request(resident, "GET", "kuvo/moves");
  assert.equal(list.status, 200, list.text);
  assert.deepEqual(list.json.moves, []);
  assert.deepEqual(list.json.away, []);
  assert.equal(fs.existsSync(path.join(here.home, "run/moves", id + ".json")), false);
  assert.equal(here.engine.sessions.length, 0);
});

test("the source keeps a bot whose folder is too large to move", {
  timeout: 45000, skip: process.platform === "win32" && "The fixture uses a Unix sparse file",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("large-source"), there = await computer("large-target");
  const { member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_largeBot", bot = "bot_large", folder = path.join(here.home, "bots", bot);
  const directory = path.join(folder, "workspace"), at = "2026-10-01T09:00:00Z";
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Trip plans", job: "", look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at }));
  write(path.join(folder, "session"), session);
  write(path.join(folder, "directory"), directory);
  write(path.join(folder, "wakes", "4102444800-Stay01"), "Stay.");
  const recording = path.join(directory, "recording.mov");
  write(recording, "");
  fs.truncateSync(recording, 1_100_000_000);
  here.agents.seed(session, { title: "Trip plans", directory, metadata: { kuvo: { bot } } });
  const sourceProcess = here.start(), destinationProcess = there.start();
  const [source] = await Promise.all([sourceProcess.ready(), destinationProcess.ready()]);
  await until(async () => (await request(source, "GET", `kuvo/moves/places?kind=bot&id=${bot}`)).json?.places?.some(place => place.key === member.key && place.ok),
    "The bot's move did not become available", 15000);
  const begun = await request(source, "POST", "kuvo/moves", { kind: "bot", id: bot, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const id = begun.json.move.id;
  await moveRetired(here, id, () => sourceProcess.log() + "\n" + destinationProcess.log());
  const receipt = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
  assert.deepEqual(receipt.json, {
    state: "failed",
    message: "Trip plans is more than 1 GB, too big to move to another computer, so it stays where it is.",
  });
  assert.ok(hasAgentSession(here, session));
  assert.equal(agentSessionIds(there).length, 0);
  assert.equal(fs.statSync(recording).size, 1_100_000_000);
  assert.deepEqual([wakesOf(here.home, bot).hold, wakesOf(here.home, bot).wakes.map(wake => wake.note)], [null, ["Stay."]]);
  assert.equal(fs.existsSync(path.join(there.home, "run/moves", id + ".json")), false);
});

test("a move recovers when every part in its first window is lost", {
  timeout: 75000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("lost-window-source"), there = await computer("lost-window-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_lostInitialWindow", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  const bytes = Buffer.concat(Array.from({ length: 18_000 }, (_, index) => createHash("sha256").update(String(index)).digest()));
  here.agents.seed(session, { title: "Long conversation", directory, messages: [{ id: "msg_lostWindow", type: "user", text: bytes.toString("base64") }] });
  const { openOneWay, Frame } = await testMail(t);
  const first = new Set(), retries = [];
  const a = Buffer.from(main.address, "base64url"), b = Buffer.from(member.address, "base64url");
  const receiver = Buffer.alloc(32, 2), sender = Buffer.from(main.key, "base64url");
  t.after(relay.intercept(a, b, packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const move = JSON.parse(openOneWay(packet.payload.subarray(5), receiver, sender).payload).move;
    if (move?.op !== "part") return false;
    if (first.size < 16 && !first.has(move.i)) {
      first.add(move.i);
      return true;
    }
    if (first.has(move.i)) retries.push(move.i);
    return false;
  }));
  const source = here.start(), destination = there.start();
  const [resident] = await Promise.all([source.ready(), destination.ready()]);
  await readyToMove(resident, session, member);
  const begun = await request(resident, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  await until(() => first.size === 16, "The source did not fill the first window");
  assert.equal(agentSessionIds(there).length, 0);
  await until(() => retries.length >= 8, "The source did not retry its lost parts", 30000);
  assert.deepEqual(retries.slice(0, 8), [0, 1, 2, 3, 4, 5, 6, 7]);
  await moveRetired(here, begun.json.move.id, () => source.log() + "\n" + destination.log());
  const outcome = await request(resident, "GET", "kuvo/moves/receipt?id=" + begun.json.move.id);
  assert.equal(outcome.json?.state, "done", outcome.text);
  assert.equal((await agentUsers(there, session))[0].text, bytes.toString("base64"));
});

test("a one-part move waits for the acknowledgement of part zero", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("one-part-source"), there = await computer("one-part-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_onePart", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { directory });
  const codec = await testMail(t);
  const outgoing = mailBetween(relay, codec, here, there);
  const incoming = mailBetween(relay, codec, there, here);
  const [from, to] = [main, member].map(peer => Buffer.from(peer.address, "base64url"));
  const barrier = "mov_ackBarrier";
  let part, checked;
  const release = relay.intercept(from, to, packet => {
    const move = outgoing.read(packet)?.move;
    if (move?.op === "part") {
      part ??= move;
      return true;
    }
    if (move?.op === "failed" && move.id === barrier) checked = true;
    return false;
  });
  t.after(release);
  const [source] = await Promise.all([here.start().ready(), there.start().ready()]);
  await readyToMove(source, session, member);
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const { id } = begun.json.move;
  await until(() => part, "The source did not send its part");
  const { generation, hash, i, of } = part;
  assert.equal(i, 0);
  assert.equal(of, 1);
  const send = move => incoming.send({ formatVersion: 1, move });
  send({ op: "got", id, generation, hash, i: 1 });
  // The next request on the same connection proves the source handled the preceding ack.
  send({ op: "arrive", id: barrier, generation, hash });
  await until(() => checked, "The source did not answer the following arrival query");
  const before = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
  assert.equal(before.status, 200, before.text);
  assert.equal(before.json.move.sent ?? 0, 0, "An out-of-range acknowledgement must not count as copied bytes");
  release();
  outgoing.send({ move: part });
  await until(async () => {
    const reply = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
    assert.notEqual(reply.json?.state, "failed", reply.text);
    return reply.json?.state === "done";
  }, "The move did not finish after the real acknowledgement");
  assert.ok(hasAgentSession(there, session));
});

test("a brief relay drop during a move neither marks the peer away nor sends a duplicate offer", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("brief-drop-source"), there = await computer("brief-drop-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_briefDrop", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { directory });
  const outgoing = mailBetween(relay, await testMail(t), here, there);
  const [from, to] = [main, member].map(peer => Buffer.from(peer.address, "base64url"));
  let offers = 0;
  let heldOffer = null;
  const release = relay.intercept(from, to, packet => {
    const move = outgoing.read(packet)?.move;
    if (move?.op !== "offer") return false;
    offers += 1;
    heldOffer ??= move;
    return true;
  });
  t.after(release);
  const [source] = await Promise.all([here.start().ready(), there.start().ready()]);
  await readyToMove(source, session, member);
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const { id } = begun.json.move;
  await until(() => offers === 1, "The source did not send its initial move offer");

  // Drop and reconnect only the source's relay link while the first offer is in flight.
  const reconnect = relay.disconnect(from);
  try {
    await until(() => !relay.has(from), "The source relay connection did not close");
  } finally {
    reconnect();
  }
  await until(() => relay.has(from), "The source did not reconnect to the relay", 12000);
  // Let the reconnect round and a driver tick settle before checking for duplicate offers.
  await new Promise(resolve => setTimeout(resolve, 1500));
  assert.equal(offers, 1, "Reconnecting after a brief transport drop must not send a duplicate offer");
  const reachFile = path.join(here.home, "run/peer-reach.json");
  const reach = fs.existsSync(reachFile) ? readJSON(reachFile) : {};
  assert.equal(reach[member.key], undefined, "A local transport drop must not mark the peer unreachable");
  const computers = await request(source, "GET", "kuvo/computers");
  assert.equal(computers.status, 200, computers.text);
  const peerRow = computers.json.computers.find(row => row.key === member.key);
  assert.ok(peerRow && peerRow.reach === "connected", computers.text);
  const mid = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
  assert.equal(mid.status, 200, mid.text);
  assert.equal(mid.json.state, "moving", mid.text);

  release();
  outgoing.send({ move: heldOffer });
  await until(async () => {
    const reply = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
    assert.notEqual(reply.json?.state, "failed", reply.text);
    return reply.json?.state === "done";
  }, "The move did not finish after releasing the held offer");
  assert.ok(hasAgentSession(there, session));
});

for (const restart of ["destination", "source", "source with damaged staging"]) {
test(`a ${restart} resumes a partial move after restarting`, {
  timeout: 50000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("partial-source"), there = await computer("partial-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_partialCopy", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  const said = Buffer.concat(Array.from({ length: 1300 }, (_, index) =>
    createHash("sha256").update(String(index)).digest())).toString("base64");
  here.agents.seed(session, { directory, messages: [{ type: "user", text: said }] });
  write(path.join(here.home, "wakes", session, "session"), session);
  write(path.join(here.home, "wakes", session, "wakes", "4102444800-Part01"), "Later");
  const codec = await testMail(t);
  const outgoing = mailBetween(relay, codec, here, there);
  const incoming = mailBetween(relay, codec, there, here);
  const [from, to] = [main, member].map(peer => Buffer.from(peer.address, "base64url"));
  let remaining, firstAck;
  const release = relay.intercept(from, to, packet => {
    const move = outgoing.read(packet)?.move;
    if (move?.op !== "part" || move.i === 0) return false;
    remaining ??= move;
    return true;
  });
  t.after(release);
  t.after(relay.intercept(to, from, packet => {
    const move = incoming.read(packet)?.move;
    if (move?.op === "got" && move.i === 0) firstAck = move;
    return false;
  }));
  const sourceProcess = here.start(), targetProcess = there.start();
  let [source, target] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  await readyToMove(source, session, member);
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const { id } = begun.json.move;
  await until(() => remaining && firstAck, "The destination did not keep the first part", 15000);
  assert.equal(firstAck.id, id);
  assert.equal(remaining.of, 2);
  assert.equal(remaining.i, 1);
  assert.equal(agentSessionIds(there).length, 0);
  for (const [resident, place, progress] of [
    [source, member.name, "Moving to " + member.name + "…"],
    [target, main.name, "Moving to this computer…"],
  ]) {
    const result = await request(resident, "GET", "kuvo/moves");
    assert.equal(result.status, 200, result.text);
    const move = result.json.moves.find(move => move.id === id);
    assert.equal(move?.place, place, result.text);
    assert.equal(move.progress, progress);
    assert.equal(move.stage, "copying");
    assert.ok(move.size > 0 && (move.sent ?? 0) <= move.size);
  }
  let restarted;
  if (restart === "destination") {
    await targetProcess.stop();
    await until(() => !relay.has(to), "The stopped destination did not leave the relay");
    const afterStop = relay.delivered.length;
    restarted = there.start();
    await restarted.ready();
    await until(() => announcedAgents(here.home)[member.key]?.features?.includes("moves.two-computers")
      && toldAgain(here, member, incoming, afterStop), () => "The restarted destination did not announce that it could receive moves\n" + restarted.log());
    release();
    outgoing.send({ move: remaining });
  } else {
    await sourceProcess.stop();
    await until(() => !relay.has(from), "The stopped source did not leave the relay");
    if (restart !== "source") write(path.join(here.home, "run/moves", id, "bundle.tgz"), "damaged");
    release();
    const afterStop = relay.delivered.length;
    restarted = here.start();
    source = await restarted.ready();
    await until(async () => {
      const receipt = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
      assert.notEqual(receipt.json?.state, "failed", receipt.text);
      return receipt.json?.state === "done";
    }, () => restarted.log() + targetProcess.log(), 25000);
    const parts = outgoing.sent(afterStop).map(row => row.move).filter(move => move?.op === "part");
    assert.deepEqual(parts.map(move => move.i), restart === "source" ? [1] : [0, 1]);
  }
  await moveRetired(here, id, () => sourceProcess.log() + "\n" + restarted.log());
  const receipt = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
  assert.equal(receipt.json.state, "done", receipt.text);
  assert.equal(agentSessionIds(there).filter(id => id === session).length, 1);
  assert.equal((await agentUsers(there, session))[0].text, said);
  assert.deepEqual(wakesOf(there.home, session).wakes.map(wake => wake.note), ["Later"]);
});
}

test("a move carries replay evidence saved after the first offer", {
  timeout: 75000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("evidence-source"), there = await computer("evidence-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_lateEvidence", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { directory });
  const setup = readJSON(path.join(here.home, "run/link.json")).setup.id;
  const draft = "msg_lateEvidence";
  const address = createHash("sha256").update(JSON.stringify(["typed-draft", setup, session, draft])).digest("base64url");
  const evidence = { formatVersion: 1, digest: "scoped:" + "C".repeat(43),
    draftReplayFence: { setup, session, id: draft } };
  const file = path.join("run/owned-data/mutations", address + ".json");
  const { openOneWay, Frame } = await testMail(t);
  const [from, to] = [main, member].map(peer => Buffer.from(peer.address, "base64url"));
  const generations = new Set();
  t.after(relay.intercept(from, to, packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const { payload } = openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 2), Buffer.from(main.key, "base64url"));
    const move = JSON.parse(payload).move;
    if (move?.op === "offer") {
      if (!generations.size) write(path.join(here.home, file), JSON.stringify(evidence));
      generations.add(move.generation);
    }
    return false;
  }));
  const sourceProcess = here.start(), destinationProcess = there.start();
  const [source] = await Promise.all([sourceProcess.ready(), destinationProcess.ready()]);
  await until(() => {
    try { return announcedAgents(here.home)[member.key]?.features?.includes("data.forward-evidence"); }
    catch { return false; }
  }, "The destination did not announce support for forwarding evidence");
  await readyToMove(source, session, member);
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const { id } = begun.json.move;
  const installed = path.join(there.home, file);
  const outcome = path.join(here.home, "run/moves", id + ".outcome.json");
  const journal = computer => {
    const file = path.join(computer.home, "run/moves", id + ".json");
    return fs.existsSync(file) ? readJSON(file) : null;
  };
  await until(() => {
    if (fs.existsSync(outcome)) assert.notEqual(readJSON(outcome).ok, false, fs.readFileSync(outcome, "utf8"));
    return fs.existsSync(installed);
  }, () => "The destination never installed the evidence\n" + JSON.stringify({
    generations: [...generations], source: journal(here), destination: journal(there),
  }) + "\n" + sourceProcess.log() + "\n" + destinationProcess.log(), 20000);
  await until(() => fs.existsSync(outcome), () => "The source did not record the move result\n"
    + sourceProcess.log() + "\n" + destinationProcess.log(), 30000);
  const receipt = await request(source, "GET", "kuvo/moves/receipt?id=" + id, undefined, {}, 20000);
  assert.equal(receipt.status, 200, receipt.text);
  assert.equal(receipt.json.state, "done", receipt.text);
  assert.equal(receipt.json.move.to, member.key, receipt.text);
  assert.deepEqual([...generations], [1, 2], "An offer prepared before the decision must be rebuilt");
  assert.deepEqual(readJSON(installed), evidence);
});

test("a moved conversation's submitted-message receipt stays with its original issuer", { timeout: 90000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("receipt-issuer"), there = await computer("receipt-new-owner");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_submittedBeforeMove", message = "msg_beforeHandoff";
  const directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { title: "Notes for the move", directory });
  const source = here.start(), destination = there.start();
  const [original, current] = await Promise.all([source.ready(), destination.ready()]);
  const route = `kuvo/sessions/${session}`, desktop = { "x-kuvo-from": "app" };
  await readyToMove(original, session, member);
  const available = await request(original, "GET", route + "/submissions?scope=1", undefined, desktop);
  assert.equal(available.status, 200, available.text);
  assert.equal(available.json.currentOwner, main.key, available.text);
  const submission = `${available.json.setup}.${main.key}.${message}`;
  const body = { id: message, submission, text: "Keep my earlier message.", message: {} };
  const sent = await request(original, "POST", route + "/submit", body, desktop);
  assert.equal(sent.status, 200, sent.text);
  assert.equal(sent.json.message, message, sent.text);
  await until(async () => {
    const rows = await here.agents.rows(original, session);
    return rows.some(row => row.id === message) && rows.at(-1)?.type === "idle";
  }, "The submitted turn did not finish");
  const moving = await request(original, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(moving.status, 202, moving.text);
  await moveRetired(here, moving.json.move.id, () => source.log() + "\n" + destination.log());
  const movedReceipt = await request(original, "GET", "kuvo/moves/receipt?id=" + moving.json.move.id);
  assert.equal(movedReceipt.json?.state, "done", movedReceipt.text);

  const receipt = await until(async () => {
    const read = await request(original, "GET", route + "/submissions/" + submission, undefined, desktop);
    assert.equal(read.status, 200, read.text);
    return read.json.complete && read.json.outcomes.length ? read.json : false;
  }, () => "The issuing computer did not find its receipt after the move\n" + source.log() + "\n" + destination.log(), 20000);
  assert.equal(receipt.currentOwner, member.key);
  assert.equal(receipt.outcomes.length, 1);
  const [outcome] = receipt.outcomes;
  assert.deepEqual([outcome.status, outcome.originalOwner, outcome.effect.message], ["committed", main.key, message]);
  const otherReader = await request(current, "GET", route + "/submissions/" + submission, undefined, desktop);
  assert.equal(otherReader.status, 200, otherReader.text);
  assert.deepEqual(otherReader.json.outcomes, [], "The other computer cannot impersonate the submitter");
  const oldDraft = await request(current, "POST", route + "/draft", { id: message, text: body.text, message: {} }, desktop);
  assert.equal(oldDraft.status, 409, oldDraft.text);
  assert.deepEqual((await agentUsers(there, session)).map(row => row.id), [message]);
  assert.ok(there.agents.sent("session/prompt").length === 0);
});

test("a conversation moves at the first try from a computer that has done much and goes on writing receipts", {
  timeout: 90000,
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("move-receipt-index"), there = await computer("move-index-destination");
  const { member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const setup = readJSON(path.join(here.home, "run/link.json")).setup.id;
  const session = "ses_indexedMove", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { title: "Indexed chat", directory });
  const key = value => createHash("sha256").update(JSON.stringify(value)).digest("base64url");
  const store = path.join(here.home, "run/owned-data/mutations");
  let written = 0;
  const receipt = () => write(path.join(store, key(["unrelated", written++]) + ".json"), JSON.stringify({ digest: "d".repeat(43) }));
  while (written < 3000) receipt();
  const message = "msg_beforeIndexedMove";
  const shadow = key(["typed-draft", setup, session, message]);
  const fence = { formatVersion: 1, digest: "scoped:" + "C".repeat(43), draftReplayFence: { setup, session, id: message } };
  write(path.join(store, shadow + ".json"), JSON.stringify(fence));
  // One that's cut off could have been this conversation's: it stays behind, and the result says so.
  write(path.join(store, key(["cut", "off"]) + ".json"), '{"formatVersion":1,"dig');
  const source = here.start();
  const destination = there.start();
  const [original] = await Promise.all([source.ready(), destination.ready()]);
  await readyToMove(original, session, member);
  const start = () => request(original, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  const settled = async id => {
    await moveRetired(here, id, () => source.log() + "\n" + destination.log());
    const receipt = await request(original, "GET", "kuvo/moves/receipt?id=" + id);
    assert.equal(receipt.status, 200, receipt.text);
    return receipt.json;
  };
  const goesOn = setInterval(receipt, 250);
  t.after(() => clearInterval(goesOn));
  const first = await start();
  assert.equal(first.status, 202, first.text);
  const outcome = await settled(first.json.move.id);
  assert.equal(outcome.state, "done", JSON.stringify(outcome));
  assert.match(outcome.note ?? "", /couldn’t read some of this computer’s records .* stayed behind/, JSON.stringify(outcome));
  assert.deepEqual(readJSON(path.join(there.home, "run/owned-data/mutations", shadow + ".json")), fence);
});

test("handoff preserves a settled forwarding decision and rejects a conflicting one", { timeout: 60000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("handoff-source"), there = await computer("handoff-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const setup = readJSON(path.join(here.home, "run/link.json")).setup.id;
  const directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  const cases = [
    { session: "ses_keepSettledDecision", operation: "settledQueue", conflict: false },
    { session: "ses_conflictingDecision", operation: "differentQueue", conflict: true },
  ];
  for (const entry of cases) {
    const { session, operation, conflict } = entry;
    here.agents.seed(session, { directory });
    const address = createHash("sha256").update(JSON.stringify(["scoped-forward", setup, operation])).digest("base64url");
    const file = "run/owned-data/mutations/" + address + ".json";
    const record = { formatVersion: 1, digest: "A".repeat(43), at: 1, forward: {
      kind: "forwardedSessionDecisions", setup, operation, owner: main.key, submitter: { kind: "computer" },
      area: "ownership", record: session, ref: { kind: "sessionQueue", id: session },
    } };
    const settled = { ...record, at: 2, answer: { status: 200, value: { paused: true } } };
    const sending = conflict ? { ...record, answer: { status: 200, value: { paused: false } } } : record;
    write(path.join(here.home, file), JSON.stringify(sending));
    write(path.join(there.home, file), JSON.stringify(settled));
    Object.assign(entry, { file, settled });
  }
  const sourceProcess = here.start(), targetProcess = there.start();
  const [source] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  await until(() => {
    try { return announcedAgents(here.home)[member.key]?.features?.includes("data.forward-evidence"); }
    catch { return false; }
  }, "The destination did not announce support for forwarding evidence");
  for (const { session, conflict, file, settled } of cases) {
    await readyToMove(source, session, member);
    const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
    assert.equal(begun.status, 202, begun.text);
    const { id } = begun.json.move;
    await moveRetired(here, id, () => sourceProcess.log() + "\n" + targetProcess.log());
    const result = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
    assert.equal(result.status, 200, result.text);
    assert.equal(result.json.state, conflict ? "failed" : "done", result.text);
    assert.deepEqual(readJSON(path.join(there.home, file)), settled);
    assert.equal(hasAgentSession(here, session), conflict);
    await until(() => hasAgentSession(there, session) === !conflict,
      "The destination kept the wrong conversation after handoff");
  }
});

test("a conversation that keeps changing stays with its source after three offers", {
  timeout: 110000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("changing-source"), there = await computer("changing-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_changing", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  const messages = [{ id: "msg_original", type: "user", time: { created: 1 }, text: "Original." }];
  here.agents.seed(session, { title: "A changing chat", directory, messages });
  const { openOneWay, Frame } = await testMail(t);
  const [from, to] = [main, member].map(peer => Buffer.from(peer.address, "base64url"));
  const generations = new Set();
  t.after(relay.intercept(from, to, packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const { payload } = openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 2), Buffer.from(main.key, "base64url"));
    const move = JSON.parse(payload).move;
    if (move?.op === "offer" && !generations.has(move.generation)) {
      generations.add(move.generation);
      messages.push({ id: "msg_during" + move.generation, type: "user", time: { created: move.generation + 1 }, text: "And this." });
      const row = messages.at(-1);
      const db = new DatabaseSync(path.join(agentFolder(here), session, "messages-v1.sqlite"));
      try {
        db.exec("PRAGMA busy_timeout=5000");
        db.prepare("INSERT INTO message(position,id,body) SELECT coalesce(max(position),0)+1,?,? FROM message")
          .run(row.id, JSON.stringify(row));
      } finally { db.close(); }
    }
    return false;
  }));
  const sourceProcess = here.start(), targetProcess = there.start();
  const [source] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  await readyToMove(source, session, member);
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const { id } = begun.json.move;
  await moveRetired(here, id, () => "Offered generations " + [...generations].join(", ")
    + "\n" + sourceProcess.log() + "\n" + targetProcess.log(), 85000);
  const receipt = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
  assert.equal(receipt.json.state, "failed", receipt.text);
  assert.match(receipt.json.message, /kept getting messages while it moved, so it stayed where it is/);
  assert.deepEqual([...generations], [1, 2, 3]);
  assert.ok(hasAgentSession(here, session));
  assert.equal((await agentUsers(here, session)).length, 4);
  assert.ok(!hasAgentSession(there, session));
});

test("an older incoming copy without import proof stays held after a drop", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("unproven-import");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const id = "mov_UnprovenImport", session = "ses_UnprovenImport", hash = "A".repeat(43);
  here.engine.sessions.push(sessionOf({ id: session, directory: path.join(here.home, "chats") }));
  const file = "run/moves/" + id + ".json";
  save(file, { id, thing: session, name: "Existing conversation", kind: "chat", from: member.key,
    to: main.key, peer: member.key, role: "to", stage: "copying", sessions: [session],
    started: Date.now(), safeSwitch: true, complete: true, wasPaused: false, generation: 1, hash });
  const { sealOneWay, openOneWay, frame, readFrame, Frame } = await testMail(t);
  const secret = Buffer.alloc(32, 2), source = Buffer.from(main.key, "base64url");
  const peer = relay.device(Buffer.alloc(32, 52));
  t.after(() => peer.leave());
  const resident = await here.start().ready();
  const address = Buffer.from(main.address, "base64url");
  await until(() => relay.has(address), "The receiving computer did not connect");
  assert.equal((await request(resident, "GET", "kuvo/moves")).status, 200);
  const envelope = Buffer.from(JSON.stringify({ move: { op: "drop", id, generation: 1, hash }, at: Date.now(), formatVersion: 1 }));
  const { message } = sealOneWay(envelope, secret, source);
  peer.send(address, frame(Frame.mail, 0, message));
  await until(async () => {
    const delivery = await peer.next();
    const packet = readFrame(delivery.subarray(17));
    return packet?.kind === Frame.mail &&
      JSON.parse(openOneWay(packet.body, secret, source).payload).move?.op === "dropped";
  }, "The original computer was not told it could stay active");
  assert.equal(readJSON(path.join(here.home, file)).dropping, true);
  assert.ok(here.engine.sessions.some(each => each.id === session));
  assert.ok((await request(resident, "GET", "kuvo/moves")).json.away.includes(session));
});

for (const reverse of [false, true]) {
  test(`a live chat, a held queue, and letters ${reverse ? "move back" : "move to the other computer"}`, { timeout: 360000 }, async t => {
    const { computer, relay } = await agentBench(t);
    const source = await computer("live-source");
    const destination = await computer("live-destination");
    const { main, member } = seedPeerSetup(source.home, relay.url, reverse ? 2 : 1);
    seedPeerSetup(destination.home, relay.url, reverse ? 1 : 2);
    const [from, to] = reverse ? [member, main] : [main, member];
    const cuts = !reverse && fs.existsSync(wireFixture)
      ? cutMoveMail(relay, await testMail(t), source, destination, from, to) : null;
    if (cuts) t.after(() => cuts.close());
    const job = "ses_liveChat", child = "ses_liveChild", waiting = "msg_pausedMessage";
    const chats = path.join(source.home, "chats");
    fs.mkdirSync(chats, { recursive: true });

    source.agents.seed(child, { title: "Live child", directory: chats, parent: job });
    const siblings = Array.from({length: 100}, (_, index) => `ses_liveSibling${index}`);
    for (const id of siblings) source.agents.seed(id, { directory: chats, parent: job });
    const transcript = [{ id: "msg_originalMessage", type: "user", text: "Keep this conversation.", time: { created: 1 } }];
    const queued = { id: waiting, text: "Wait for a resume after the move.", delivery: "queue" };
    source.agents.seed(job, { title: "Live transfer", directory: chats, messages: transcript });
    saveQueue(source.home, job, { paused: true, held: [], userPaused: true, waiting: [{ id: waiting, text: queued.text }] });
    const noteFile = path.join("run/work/notes", `${job}.ordinary.json`);
    const notes = { version: 1, notes: { carried: {
      versions: [{ revision: "R".repeat(43), deleted: false, fields: { text: "Keep this ordinary note." } }],
      choices: [], receipts: [], additions: {},
    } } };
    write(path.join(source.home, noteFile), JSON.stringify(notes));
    const setup = readJSON(path.join(source.home, "run/link.json")).setup.id;
    const address = createHash("sha256").update(JSON.stringify(["typed-draft", setup, job, "msg_alreadyClaimed"])).digest("base64url");
    const fenceFile = path.join("run/owned-data/mutations", address + ".json");
    const fence = { formatVersion: 1, digest: "scoped:" + "C".repeat(43),
      draftReplayFence: { setup, session: job, id: "msg_alreadyClaimed" } };
    write(path.join(source.home, fenceFile), JSON.stringify(fence));
    const srcProcess = source.start(), destProcess = destination.start();
    const started = await Promise.all([srcProcess.ready(), destProcess.ready()]);
    const src = started[0];
    let dest = started[1];
    await until(() => {
      try {
        return announcedAgents(source.home)[to.key]?.features?.includes("moves.two-computers");
      } catch { return false; }
    }, () => "The source did not hear the destination's move capability\n" + destProcess.log(), 15000);
    await readyToMove(src, job, to);
    const beginMove = () => request(src, "POST", "kuvo/moves", { kind: "chat", id: job, to: to.key, receipt: true });
    const simultaneous = await Promise.all([beginMove(), beginMove()]);
    assert.deepEqual(simultaneous.map(reply => reply.status).sort(), [202, 409],
      simultaneous.map(reply => reply.text).join("\n"));
    const begin = simultaneous.find(reply => reply.status === 202);
    assert.match(simultaneous.find(reply => reply.status === 409).json.message, /moving to another computer/);
    const id = begin.json.move.id;
    if (cuts) {
      await cuts.resume();
      const proof = path.join(destination.home, "run/moves/decisions", id + ".json");
      assert.equal(readJSON(proof).as, "switched");
      const still = await request(src, "GET", "kuvo/moves/receipt?id=" + id);
      assert.equal(still.json.state, "moving");
      await destProcess.stop();
      dest = await destination.start().ready();
      const online = await request(dest, "GET", "kuvo/moves");
      assert.equal(online.status, 200, online.text);
      await cuts.recoverSwitch(async () => {
        const waiting = await until(async () => {
          const state = await request(src, "GET", "kuvo/moves/receipt?id=" + id);
          assert.equal(state.json?.state, "moving", state.text);
          return state.json.move.waiting && state.json.move;
        }, "The source never reported waiting for the switch acknowledgement", 105000, 200);
        assert.equal(waiting.progress, `Waiting for ${to.name}…`);
      });
    }
    const completed = await until(async () => {
      const answer = await request(src, "GET", "kuvo/moves/receipt?id=" + id);
      assert.equal(answer.status, 200, answer.text);
      assert.notEqual(answer.json.state, "failed", JSON.stringify(answer.json) + "\n" + srcProcess.log() + "\n" + destProcess.log());
      return answer.json.state === "done" && answer.json;
    }, () => "The transfer did not finish\n" + srcProcess.log() + "\n" + destProcess.log(), cuts ? 70000 : 90000);
    assert.equal(completed.message, `Moved to ${to.name}.`);
    const decision = readJSON(path.join(destination.home, "run/moves/decisions", id + ".json"));
    assert.equal(decision.as, "switched");
    assert.equal(decision.peer, from.key);
    assert.equal(decision.generation, 1);
    assert.match(decision.hash, /^[A-Za-z0-9_-]{43}$/);
    assert.deepEqual((await agentUsers(destination, job)).map(({id, text}) => ({id, text})), transcript.map(({id, text}) => ({id, text})));
    assert.equal(readJSON(path.join(agentFolder(destination), child, "session.json")).parentID, job);
    assert.deepEqual(agentSessionIds(destination).filter(each => siblings.includes(each)).sort(), siblings.sort());
    // The receipt says "done" once the conversation belongs to the other computer. Only then does
    // this one back up and remove each of its 102 conversations, flushing every step to disk: wait
    // for that to finish, then nothing may be left. A clean-up that fails is tried again only after
    // 60 seconds, so it still fails here.
    await moveRetired(source, id, () => srcProcess.log() + "\n" + destProcess.log(), 45000);
    assert.deepEqual(agentSessionIds(source), [], "The retired original was not removed\n" + srcProcess.log());
    const arrived = savedQueue(destination.home, job);
    assert.deepEqual(arrived.waiting.map(row => row.message), [{ ...queued, metadata: { kuvo: { person: true } } }]);
    assert.equal(arrived.heldBy, "person");
    assert.deepEqual(readJSON(path.join(destination.home, noteFile)), {
      ...notes, move: `${id}:${decision.generation}:${decision.hash}`,
    });
    assert.deepEqual(readJSON(path.join(destination.home, fenceFile)), fence);
    assert.ok(readJSON(path.join(source.home, "run/moves/moved.json")).some(row => row.session === job && row.key === to.key));
    const resume = await request(dest, "POST", `kuvo/sessions/${job}/queue/resume`, {}).catch(error => { throw new Error("Resuming the moved chat's queue: " + destProcess.log(), { cause: error }); });
    assert.equal(resume.status, 200, resume.text);
    await until(async () => (await agentUsers(destination, job)).some(each => each.id === waiting), "The held message did not go after resume");

    // Its former owner is recorded in the envelope. The source's move
    // journal must resolve the new owner, and delivery uses the usual inbox.
    const text = "The sender on its earlier computer reached this moved chat.";
    write(path.join(source.home, "run/outbox/sending/liveLetter.json"), JSON.stringify({ to: job, text, at: Date.now(), peer: from.key, wait: false }));
    await until(async () => (await agentUsers(destination, job)).some(each => each.text?.includes(text)), "The letter never reached the moved chat", 17000);
    assert.equal((await agentUsers(destination, job)).filter(each => each.text?.includes(text)).length, 1);
    if (!reverse) {
      const left = path.join(source.home, "run/moves/left.json");
      const backup = readJSON(left).find(each => each.id === id);
      assert.ok(fs.existsSync(backup.trash));
      await until(async () => (await destination.agents.rows(dest, job)).at(-1)?.type === "idle", "The delivered letter did not finish");
      await readyToMove(dest, job, from);
      const returning = await request(dest, "POST", "kuvo/moves", { kind: "chat", id: job, to: from.key, receipt: true });
      assert.equal(returning.status, 202, returning.text);
      await until(async () => {
        const result = await request(dest, "GET", "kuvo/moves/receipt?id=" + returning.json.move.id);
        assert.notEqual(result.json?.state, "failed", result.text);
        return result.json?.state === "done";
      }, () => "The moved chat did not return to its first computer\n" + srcProcess.log() + "\n" + destProcess.log(), 90000);
      assert.ok(!fs.existsSync(backup.trash));
      assert.ok(!fs.existsSync(left) || !readJSON(left).some(each => each.id === id));
      assert.ok((await agentUsers(source, job)).some(each => each.text?.includes(text)));
      assert.equal(readJSON(path.join(agentFolder(source), child, "session.json")).parentID, job);
    }
  });
}

test("move places preserves the reason a conversation cannot leave on its own", { timeout: 45000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("places-reasons"), there = await computer("places-peer");
  const { member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const directory = path.join(here.home, "chats"), project = path.join(here.env.HOME, "website");
  for (const folder of [directory, project]) fs.mkdirSync(folder, { recursive: true });
  here.agents.seed("ses_main", { directory });
  here.agents.seed("ses_project", { directory: project });
  here.agents.seed("ses_side", { directory, metadata: { kuvo: { sideOf: "ses_main" } } });
  here.agents.seed("ses_child", { directory, parent: "ses_main" });
  const [source] = await Promise.all([here.start().ready(), there.start().ready()]);
  await readyToMove(source, "ses_main", member);
  for (const id of ["ses_project", "ses_side", "ses_child", "ses_unknown"]) {
    const places = await request(source, "GET", "kuvo/moves/places?kind=chat&id=" + id);
    const begin = await request(source, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
    if (id === "ses_project") {
      // It can leave with its files. An older caller cannot send just the conversation.
      assert.equal(places.status, 200, places.text);
      assert.equal(places.json.project.name, "website");
      assert.ok(places.json.places.some(place => place.key === member.key && place.ok));
      assert.equal(begin.status, 409, begin.text);
      assert.match(begin.json.message, /can’t move without its files/);
      continue;
    }
    assert.equal(places.status, id === "ses_unknown" ? 404 : 409, places.text);
    assert.equal(places.status, begin.status, begin.text);
    assert.deepEqual(places.json, begin.json);
  }
});

test("move destinations show the other computer and wait for a running turn", { timeout: 45000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("places-source"), there = await computer("places-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const id = "ses_movePlaces", chats = path.join(here.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  here.agents.seed(id, { title: "Trip plans", directory: chats });
  const from = here.start(), to = there.start();
  let [source] = await Promise.all([from.ready(), to.ready()]);
  const places = session => request(source, "GET", "kuvo/moves/places?kind=chat&id=" + session);
  const ready = await until(async () => {
    const reply = await places(id);
    assert.equal(reply.status, 200, reply.text);
    return reply.json.places[0]?.ok && reply.json;
  }, "The destination did not become available", 15000);
  const intro = "Its conversation and wake-ups move with it.";
  const end = `New messages and wake-ups wait during the move. Antigravity starts a new conversation there with what was said so far. Vault items, integrations and browser sign-ins stay on ${main.name}. The original goes to Kuvo’s trash folder on ${main.name}.`;
  const destination = message => ({ places: [{ key: member.key, name: member.name, kind: "machine", ok: true,
    confirm: { title: `Move “Trip plans” to ${member.name}?`, label: "Move", message } }], stays: { startsOver: "Antigravity" } });
  assert.deepEqual(ready, destination(intro + " " + end));
  await here.agents.holdTurn(id);
  const busy = await places(id);
  assert.deepEqual(busy.json, destination(intro + " A turn is running. The move waits up to a minute for it to finish. " + end));
  const missing = await places("ses_doesNotExist");
  assert.equal(missing.status, 404);
  assert.deepEqual(missing.json, { message: "It isn’t on this computer any more." });

  await here.agents.finishTurn(id);
  await Promise.all([from.stop(), to.stop()]);
  const reach = JSON.stringify({ [member.key]: Date.now() });
  write(path.join(here.home, "run/peer-reach.json"), reach);
  write(path.join(here.home, "run/peer-reach-checked.json"), reach);
  source = await here.start().ready();
  const away = await places(id);
  assert.equal(away.status, 200, away.text);
  assert.deepEqual(away.json, { places: [{ key: member.key, name: member.name, kind: "machine", ok: false,
    why: `${member.name} isn’t connected. Connect to it, then try again.`, note: "Can’t be reached" }], stays: { startsOver: "Antigravity" } });
});

test("a computer that predates moves is listed as needing an update and refuses admission", { timeout: 35000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("new-move-source");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const id = "ses_needsMoveSupport", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(id, { title: "Trip plans", directory });
  save("run/peer-agents.json", { [member.key]: { at: Date.now(), kind: "machine", list: [], features: ["sessions", "bots"] } });
  const old = relay.device(Buffer.alloc(32, 52));
  t.after(() => old.leave());
  const source = await here.start().ready();
  await until(() => relay.has(Buffer.from(main.address, "base64url")), "The source did not join the relay");
  await until(async () => (await request(source, "GET", "kuvo/agents/api/session/" + id)).status === 200,
    "The local conversation did not become ready");
  const places = await request(source, "GET", "kuvo/moves/places?kind=chat&id=" + id);
  const destination = places.json.places.find(place => place.key === member.key);
  assert.equal(destination.ok, false);
  assert.ok(destination.why.includes(member.name));
  const refused = await request(source, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  assert.equal(refused.status, 409, refused.text);
  assert.equal(refused.json.message, destination.why);
  assert.equal(agentSessionIds(here)[0], id);
});

test("notes an older computer can't take keep the conversation here, and say it updates by itself", { timeout: 60000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("notes-source");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const id = "ses_notesNeedNewer", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(id, { title: "Trip plans", directory });
  const note = path.join(here.home, "run/work/notes", id + ".ordinary.json");
  const notes = { version: 1, notes: { carried: {
    versions: [{ revision: "R".repeat(43), deleted: false, fields: { text: "Keep this." } }], choices: [], receipts: [], additions: {},
  } } };
  write(note, JSON.stringify(notes));
  const now = Date.now();
  // (It takes moves, but never said it takes a conversation's notes.)
  save("run/peer-agents.json", { [member.key]: { at: now, heard: now, kind: "machine", list: [],
    features: ["moves", "moves.two-computers", "moves.agents"] } });
  const old = relay.device(Buffer.alloc(32, 52));
  t.after(() => old.leave());
  const child = here.start(), source = await child.ready();
  await until(() => relay.has(Buffer.from(main.address, "base64url")), "The source did not join the relay");
  await readyToMove(source, id, member);
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  await moveRetired(here, begun.json.move.id, () => child.log());
  const receipt = await request(source, "GET", "kuvo/moves/receipt?id=" + begun.json.move.id);
  assert.equal(receipt.json.state, "failed");
  assert.ok(receipt.json.message.includes(member.name));
  assert.ok(hasAgentSession(here, id));
  assert.deepEqual(readJSON(note).notes, notes.notes);
});

test("an offer from a computer too old for this setup's moves is refused, and says it updates by itself", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("older-offer-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  const ask = await moveMail(t, relay, main);
  await here.start().ready();
  const answer = await ask({ id: "mov_olderOffer01", op: "offer", from: member.key, kind: "chat",
    thing: "ses_olderOffer", name: "Trip plans", generation: 1,
    hash: Buffer.alloc(32, 7).toString("base64url"), size: 10, safeSwitch: true });
  assert.equal(answer.op, "refused");
  assert.equal(answer.message, "The computer it’s moving from needs a newer version of Kuvo for this move. It updates by itself: try the move again once it has.");
  assert.deepEqual(agentSessionIds(here), []);
});

test("a computer still starting its move worker asks to try again, not update", {
  timeout: 35000,
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("starting-move-source");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const id = "ses_startingMove", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(id, { title: "Trip plans", directory });
  save("run/peer-agents.json", { [member.key]: {
    at: Date.now(), kind: "machine", list: [],
    features: ["moves", "moves.check", "moves.two-computers", "moves.agents.starting"],
  } });
  const peer = relay.device(Buffer.alloc(32, 52));
  t.after(() => peer.leave());
  const source = await here.start().ready();
  await until(() => relay.has(Buffer.from(main.address, "base64url")), "The source did not join the relay");
  const message = `${member.name} is still getting ready to move conversations. Try again shortly.`;
  const places = await request(source, "GET", "kuvo/moves/places?kind=chat&id=" + id);
  assert.deepEqual(places.json.places.find(place => place.key === member.key), {
    key: member.key, name: member.name, kind: "machine", ok: false, why: message, note: "Still starting",
  });
  const refused = await request(source, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  assert.equal(refused.status, 503, refused.text);
  assert.deepEqual(refused.json, { message });
  assert.deepEqual(agentSessionIds(here), [id]);
});

test("move choices say which delegated work and unanswered questions stay home", { timeout: 45000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("stays-source"), there = await computer("stays-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const id = "ses_staysLead", first = "ses_staysWork", second = "ses_staysGrandchild", unrelated = "ses_staysOther";
  const directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(id, { title: "Trip plans", directory });
  here.agents.seed(first, { title: "Delegated work", directory, metadata: { kuvo: { startedBy: id } } });
  here.agents.seed(second, { title: "Delegated work", directory, metadata: { kuvo: { startedBy: first } } });
  here.agents.seed(unrelated, { title: "Other plans", directory });
  here.agents.seed("ses_archivedWork", { title: "Delegated work", directory,
    metadata: { "kuvo.archived": true, kuvo: { startedBy: id } } });
  const ask = { id: "ask_stays", action: "makeProject", session: id, name: "Trip plans",
    project: "trip", folderName: "trip", folder: null, at: Date.now(), given: { name: "trip" } };
  write(path.join(here.home, "run/work/asks.json"), JSON.stringify({ asks: [ask, {
    ...ask, id: "ask_alreadyAnswered", answered: { answer: "allow", text: "Done.", isError: false, at: Date.now() },
  }] }));
  const [source] = await Promise.all([here.start().ready(), there.start().ready()]);
  await readyToMove(source, id, member);
  const pathFor = session => "kuvo/moves/places?kind=chat&id=" + session;
  let observed;
  const choices = await until(async () => {
    observed = await request(source, "GET", pathFor(id));
    return observed.status === 200 && observed.json.stays?.asks === 1 && observed.json.stays?.sessions === 2 && observed;
  }, () => "The source did not publish its delegated sessions and one unanswered question\n" + observed?.text);
  const message = choices.json.places.find(place => place.key === member.key).confirm.message;
  assert.ok(message.includes(`Sessions it started stay on ${main.name}. It can still reach them from ${member.name}. Its unanswered questions stay on ${main.name}.`));
  assert.deepEqual((await request(source, "GET", pathFor(unrelated))).json.stays, { startsOver: "Antigravity" });
});

test("a waiting move reports an unanswered destination as unavailable", {
  timeout: 110000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("unanswered-move-source"), there = await computer("unanswered-move-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_unansweredMove", chats = path.join(here.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  here.agents.seed(session, { directory: chats });
  write(path.join(here.home, "wakes", session, "paused"), "user-paused");
  const [source] = await Promise.all([here.start().ready(), there.start().ready()]);
  await readyToMove(source, session, member);
  const { openOneWay } = await testMail(t);
  let checked = false;
  const remove = relay.intercept(Buffer.from(main.address, "base64url"), Buffer.from(member.address, "base64url"), packet => {
    if (packet.payload[0] !== 5) return false;
    try {
      const mail = openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 2), Buffer.from(main.key, "base64url"));
      if (JSON.parse(mail.payload).move?.op !== "check") return false;
      checked = true;
      return true;
    } catch { return false; }
  });
  t.after(remove);
  const refused = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key }, {}, 80000);
  assert.equal(checked, true);
  assert.equal(refused.status, 503, refused.text);
  assert.deepEqual(refused.json, { message: `${member.name} isn’t connected. Connect to it, then try again.` });
  assert.equal(agentSessionIds(here)[0], session);
  assert.equal(agentSessionIds(there).length, 0);
  assert.equal(wakesOf(here.home, session).hold, "user-paused");
});

test("a conversation stays home while its background work is running", { timeout: 55000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("background-source"), there = await computer("background-target");
  const { member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const id = "ses_backgroundMove", child = "ses_backgroundChild", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(id, { title: "Trip plans", directory });
  here.agents.seed(child, { directory, parent: id });
  const [source] = await Promise.all([here.start().ready(), there.start().ready()]);
  await readyToMove(source, id, member);
  const running = (session, started) => ({
    [session]: { commands: [{ id: "cmd_background", command: "npm run dev", started }], subagents: [], tasks: [] },
  });
  saveRunning(here.home, running(id, Date.now()));
  const why = "“Trip plans” has a command running. Wait for it to finish, or stop it, then move “Trip plans”.";
  const places = await until(async () => {
    const reply = await request(source, "GET", "kuvo/moves/places?kind=chat&id=" + id);
    return reply.json.places?.find(place => place.key === member.key)?.why === why && reply;
  }, "The real background watcher must report the running command");
  assert.equal(places.status, 200, places.text);
  const place = places.json.places.find(place => place.key === member.key);
  assert.equal(place.ok, false, places.text);
  assert.equal(place.why, why);
  assert.equal(place.note, "Running something");
  const move = () => request(source, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  const refused = await move();
  assert.equal(refused.status, 409, refused.text);
  assert.equal(refused.json.message, why);
  const moves = path.join(here.home, "run/moves");
  assert.ok(!fs.existsSync(moves) || !fs.readdirSync(moves).some(name => /^mov_/.test(name)));

  saveRunning(here.home, { ...running(id, Date.now() - 7 * 3600_000), ...running(child, Date.now()) });
  const started = await move();
  assert.equal(started.status, 202, started.text);
  const file = path.join(moves, started.json.move.id + ".outcome.json");
  await until(() => fs.existsSync(file), "The source did not finish checking its child's background work");
  const outcome = await request(source, "GET", "kuvo/moves/receipt?id=" + started.json.move.id);
  assert.deepEqual(outcome.json, { state: "failed", message: why });
  assert.deepEqual(agentSessionIds(here).sort(), [id, child].sort());
  assert.equal(agentSessionIds(there).length, 0);
});

test("a legacy destination refuses a missing sign-in before work is held", {
  timeout: 180000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture"
    || beta105.skip,
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("account-source"), there = await computer("account-target", await beta105.load());
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const codec = await testMail(t), incoming = mailBetween(relay, codec, there, here);
  const id = "ses_accountMove", chats = path.join(here.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  here.agents.seed(id, { title: "Account chat", directory: chats });
  const executable = path.join(there.env.PATH.split(path.delimiter)[0], process.platform === "win32" ? "agy.cmd" : "agy");
  fs.renameSync(executable, executable + ".off");
  there.agents.signOut();
  const targetProcess = there.start();
  const [source] = await Promise.all([here.start().ready(), targetProcess.ready()]);
  await until(() => {
    try { return announcedAgents(here.home)[member.key]?.features?.includes("moves.check"); }
    catch { return false; }
  }, "The source did not hear the destination's move checks", 15000);
  await readyToMove(source, id, member);
  const move = () => request(source, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
  const status = handle => request(source, "GET", "kuvo/moves/receipt?id=" + handle);
  async function refuses() {
    const begun = await move();
    assert.equal(begun.status, 202, begun.text);
    const moveId = begun.json.move.id;
    const failed = await until(async () => {
      const reply = await status(moveId);
      assert.equal(reply.status, 200, reply.text);
      assert.notEqual(reply.json.state, "done", "The chat moved despite a destination refusal");
      return reply.json.state === "failed" && reply.json;
    }, "The destination did not refuse the move within its 45-second check budget", 50000);
    assert.ok(failed.message.includes(member.name));
    assert.ok(hasAgentSession(here, id));
    assert.equal(agentSessionIds(there).length, 0);
    assert.equal(wakesOf(here.home, id).hold, null);
    await until(() => !fs.existsSync(path.join(here.home, "run/moves", moveId + ".json")),
      "The refused move did not release its reservation");
  }
  const place = member.name;
  await refuses();
  await targetProcess.stop();
  await until(() => !relay.has(Buffer.from(member.address,"base64url")), "The first destination did not disconnect");
  fs.renameSync(executable + ".off", executable);
  const signedOutAfter = relay.delivered.length;
  const signedOut = there.start();
  await signedOut.ready();
  await until(() => relay.has(Buffer.from(member.address,"base64url")), "The signed-out destination did not reconnect");
  await until(() => toldAgain(here, member, incoming, signedOutAfter), "The source did not hear the restarted destination");
  await readyToMove(source, id, member);
  await refuses();
  await signedOut.stop();
  await until(() => !relay.has(Buffer.from(member.address,"base64url")), "The signed-out destination did not disconnect");
  there.agents.signIn();
  const signedInAfter = relay.delivered.length;
  await there.start().ready();
  await until(() => relay.has(Buffer.from(member.address,"base64url")), "The signed-in destination did not reconnect");
  await until(() => toldAgain(here, member, incoming, signedInAfter), "The source did not hear the restarted destination");
  await readyToMove(source, id, member);

  const { sealOneWay, openOneWay, frame, Frame } = codec;
  const note = `On ${place}, Account chat uses the account signed in there.`;
  const a = Buffer.from(member.address, "base64url"), b = Buffer.from(main.address, "base64url");
  t.after(relay.intercept(a, b, packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const payload = JSON.parse(openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 1),
      Buffer.from(member.key, "base64url")).payload);
    if (payload.move?.op !== "checked" || !payload.move.ok) return false;
    payload.move.note = note;
    const { message } = sealOneWay(Buffer.from(JSON.stringify(payload)), Buffer.alloc(32, 2),
      Buffer.from(main.key, "base64url"));
    relay.replay({ ...packet, payload: frame(Frame.mail, 0, message) });
    return true;
  }));
  // A warning identifies a substitution. Leave the original in place.
  await refuses();
});

test("a restart restores legacy wake-up holds without releasing another move", { timeout: 45000 }, async t => {
  const { computer, relay } = await bench(t);
  const here = await computer("legacy-wake-holds");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const held = "ses_formerWakeHold", orphan = "ses_legacyOrphan", owned = "ses_namedWakeHold";
  const paused = id => path.join(here.home, "wakes", id, "paused");
  write(paused(held), "moving");
  write(paused(orphan), "moving");
  write(paused(owned), "moving:mov_otherMove");
  const id = "mov_legacyWakeHold";
  save("run/moves/" + id + ".json", {
    formatVersion: 0, id, thing: held, name: "The previous chat", kind: "chat",
    from: main.key, to: member.key, peer: member.key, role: "from", stage: "holding",
    sessions: [held], step: "done", started: 1, failed: "It stayed here.",
    folder: path.dirname(paused(held)), wasPaused: true, pausedAs: "user-paused",
  });
  const source = here.start();
  await source.ready();
  // The resident can answer before it has imported the legacy wake files.
  // This move must restore its own hold before retiring its journal.
  await moveRetired(here, id, () => source.log(), 8000);
  await until(() => wakesOf(here.home, held).hold === "user-paused" && wakesOf(here.home, orphan).hold === null, () => "The resident left old wake-ups held\n" + source.log(), 8000);
  assert.equal(wakesOf(here.home, owned).hold, "moving:mov_otherMove");
});

test("a chat's wake-ups stay held until its new computer owns it", {
  timeout: 90000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("wake-source"), there = await computer("wake-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_wakeMove", caller = "ses_returningLetterSender";
  const folder = path.join(here.home, "wakes", session);
  const sourceChats = path.join(path.dirname(here.home), "My chats");
  fs.mkdirSync(sourceChats, { recursive: true });
  here.agents.seed(session, { title: "Wake-up chat", directory: sourceChats, metadata: { kuvo: { chat: sourceChats } } });
  here.agents.seed(caller, { title: "Reader", directory: sourceChats });
  here.agents.script("Are the wake-ups here?", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "They’re here." } } }]);
  const wake = "Keep the existing wake-up.", watch = { every: "1h", check: "cat plan.txt", note: "Say what changed.", next: "4102444800", last: "2/1 1" };
  write(path.join(folder, "paused"), "user-paused\n");
  write(path.join(folder, "directory"), sourceChats);
  write(path.join(folder, "wakes", "4102444800-Keep01-1w"), wake);
  write(path.join(folder, "summaries", "Keep01"), "The plan");
  for (const [part, value] of Object.entries(watch)) write(path.join(folder, "watches", "Plan01", part), value);
  const as = ({ hold, wakes, watches, directory }) => ({ hold, directory,
    wakes: wakes.map(wake => [wake.name, wake.summary, wake.note]), watches: watches.map(watch => [watch.letters, watch.every, watch.note, watch.reading.last]) });
  const kept = (directory, hold = "user-paused") => ({ hold, directory, wakes: [["4102444800-Keep01-1w", "The plan", wake]],
    watches: [["Plan01", "1h", "Say what changed.", "2/1 1"]] });
  const codec = await testMail(t);
  const outgoing = mailBetween(relay, codec, here, there);
  const incoming = mailBetween(relay, codec, there, here);
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  let firstSwitch;
  const release = relay.intercept(from, to, packet => {
    const move = outgoing.read(packet)?.move;
    if (move?.op !== "switch") return false;
    firstSwitch = move;
    return true;
  });
  t.after(release);
  const srcProcess = here.start(binary, { KUVO_CHATS: sourceChats });
  const dstProcess = there.start();
  const [source, destination] = await Promise.all([srcProcess.ready(), dstProcess.ready()]);
  await until(() => {
    try { return announcedAgents(here.home)[member.key]?.features?.includes("moves.two-computers"); }
    catch { return false; }
  }, "The source did not hear the destination's move capability", 15000);
  await readyToMove(source, session, member);
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  const id = begun.json.move.id;
  await until(() => firstSwitch, "The held wake-ups did not reach their destination", 15000);
  assert.deepEqual(as(wakesOf(here.home, session)), kept(sourceChats, "moving:" + id));
  assert.deepEqual(as(wakesOf(there.home, session)), kept(path.join(there.home, "chats"), "moving:" + id));
  release();
  outgoing.send({ move: firstSwitch });
  const logs = () => srcProcess.log() + "\n" + dstProcess.log();
  await moveRetired(here, id, logs);
  const first = await request(source, "GET", "kuvo/moves/receipt?id=" + id);
  assert.equal(first.status, 200, first.text);
  assert.equal(first.json.state, "done", first.text);
  const left = readJSON(path.join(here.home, "run/moves/left.json")).find(row => row.id === id);
  assert.equal(wakesOf(here.home, session).there, false);
  const leftWakes = () => readJSON(path.join(left.trash, "wakes.json")).wakes.map(row => [row.name, row.note]);
  assert.deepEqual(leftWakes(), [["4102444800-Keep01-1w", wake]]);
  assert.equal(readJSON(path.join(left.trash, "conversation", session, "session.json")).id, session);
  assert.deepEqual(as(wakesOf(there.home, session)), kept(path.join(there.home, "chats")));

  const noteId = "ltr_noteAtNewOwner", words = "😀".repeat(30000);
  const asked = "[The user answered] " + words, line = "You answered: " + words;
  write(path.join(here.home, "run/outbox/sending", noteId + ".json"), JSON.stringify({
    from: null, to: session, text: asked, at: Date.now(), peer: main.key, wait: false,
    note: { from: "Your answer", words, line, delivery: "queue" },
  }));
  // These computers send a long note in parts. Check the whole note the new
  // owner kept, including the line it shows the user.
  const savedNote = await until(async () => (await agentUsers(there, session)).find(row => row.metadata?.kuvo?.note),
    "The former computer's note did not reach the new owner", 15000);
  assert.equal(savedNote.text, asked);
  assert.deepEqual(savedNote.metadata.kuvo.note, { from: "Your answer", line });
  assert.equal(hasAgentSession(here, session), false);

  // The original computer must learn the imported conversation on return.
  await until(async () => (await there.agents.rows(destination, session)).at(-1)?.type === "idle", "The new owner did not finish its note");
  let returnSwitch;
  const releaseReturn = relay.intercept(to, from, packet => {
    const move = incoming.read(packet)?.move;
    if (move?.op !== "switch") return false;
    returnSwitch = move;
    return true;
  });
  t.after(releaseReturn);
  setWakes(there.home, session, { hold: null });
  await readyToMove(destination, session, main);
  const back = await request(destination, "POST", "kuvo/moves", { kind: "chat", id: session, to: main.key, receipt: true })
    .catch(error => { throw new Error("Starting the return move\n" + dstProcess.log(), { cause: error }); });
  assert.equal(back.status, 202, back.text);
  await until(() => returnSwitch, "The returning copy did not reach its activation");
  assert.deepEqual(leftWakes(), [["4102444800-Keep01-1w", wake]]);
  releaseReturn();
  incoming.send({ move: returnSwitch });
  await moveRetired(there, back.json.move.id, logs);
  const returned = await request(destination, "GET", "kuvo/moves/receipt?id=" + back.json.move.id);
  assert.equal(returned.status, 200, returned.text);
  assert.equal(returned.json.state, "done", returned.text);
  await until(() => !fs.existsSync(left.trash), "The old backup survived the conversation's return");
  assert.equal(wakesOf(there.home, session).there, false);
  assert.deepEqual(as(wakesOf(here.home, session)), kept(sourceChats, null));

  const letter = "ltr_returnedOwner", tool = path.join(here.home, "run/replies", letter);
  let mailed = 0;
  t.after(relay.intercept(from, to, packet => {
    if (outgoing.read(packet)?.letter?.id === letter) mailed++;
    return false;
  }));
  write(tool + ".alive", "");
  const sending = path.join(here.home, "run/outbox/sending");
  write(path.join(sending, letter + ".json"), JSON.stringify({
    from: caller, to: session, text: "Are the wake-ups here?", peer: member.key, wait: true, at: Date.now(),
  }));
  const conversation = await until(async () => { const rows = await agentUsers(here, session); return rows.some(row => row.text?.includes("Are the wake-ups here?")) && rows; },
    "The old outbox address did not resolve to the local conversation", 15000);
  assert.equal(conversation.length, 2);
  const question = conversation.at(-1);
  assert.equal(question.text, `[Message from Reader · ${caller}] (They're waiting for your reply: just answer, in your words.)\n\nAre the wake-ups here?`);
  const reply = await until(() => {
    fs.utimesSync(tool + ".alive", new Date(), new Date());
    return fs.existsSync(tool + ".json") && readJSON(tool + ".json");
  }, "The local answer did not reach the waiting tool", 18000, 500);
  assert.deepEqual(reply, { from: session, to: caller, name: "Wake-up chat", text: "They’re here." });
  assert.equal(mailed, 0);
  const news = "[Session finished] \"Sign-in\" is done.";
  write(path.join(sending, "ltr_noteAtOldOwner.json"), JSON.stringify({
    to: session, text: news, at: Date.now(), peer: member.key, wait: false,
    note: { from: "Its sessions", words: "“Sign-in” finished", line: "“Sign-in” finished", delivery: "queue" },
  }));
  const localNote = await until(async () => (await agentUsers(here, session)).find(row => row.text === news), "The returned conversation did not receive its local note");
  assert.deepEqual(localNote.metadata.kuvo.note, { from: "Its sessions", line: "“Sign-in” finished" });
  assert.ok(!hasAgentSession(there, session));
});

test("a transcript read returns to its tool without prompting the conversation", { timeout: 90000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("read-source"), there = await computer("read-owner");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const sender = "ses_readSender", recipient = "ses_readTarget", archivedSession = "ses_readArchived";
  here.agents.seed(sender, { title: "Reader", directory: path.join(here.home, "chats") });
  there.agents.seed(recipient, { title: "Reservations", directory: path.join(there.home, "chats"), messages: [
    { id: "msg_readQuestion", type: "user", text: "Can you book a table?" },
    { id: "msg_readAnswer", type: "assistant", content: [{ type: "text", text: "The café is booked." }] },
    { id: "msg_undoBoundary", type: "user", text: "Undo this café detail." },
  ] });
  // The original query must find the earlier answer, but not the undone row.
  const headerFile = path.join(agentFolder(there), recipient, "session.json");
  write(headerFile, JSON.stringify({ ...readJSON(headerFile), revert: { messageID: "msg_undoBoundary" } }));
  there.agents.seed(archivedSession, { title: "Archived trip", metadata: { "kuvo.archived": true },
    directory: path.join(there.home, "chats") });
  const startedByReader = "ses_readOwnArchivedWork";
  there.agents.seed(startedByReader, { title: "Archived work", directory: path.join(there.home, "chats"),
    metadata: { "kuvo.archived": true, kuvo: { startedBy: sender } },
    messages: [{ id: "msg_answered", type: "user", text: "[The user answered] Use the window table." }],
  });
  const sourceProcess = here.start(), targetProcess = there.start();
  const [source, target] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  await Promise.all([[source, sender], [target, recipient]].map(([resident, session]) =>
    until(async () => (await request(resident, "GET", "kuvo/agents/api/session/" + session)).status === 200,
      "The conversation's agent did not become ready")));
  await until(() => [main, member].every(peer => relay.has(Buffer.from(peer.address, "base64url"))),
    "The computers did not join the relay");
  async function read(id, to, read) {
    const tool = path.join(here.home, "run/replies", id);
    write(tool + ".alive", "");
    write(path.join(here.home, "run/outbox/sending", id + ".json"), JSON.stringify({
      from: sender, to, text: "Read the conversation", peer: member.key, wait: true, read, at: Date.now(),
    }));
    return until(() => {
      fs.utimesSync(tool + ".alive", new Date(), new Date());
      return fs.existsSync(tool + ".json") && readJSON(tool + ".json");
    }, () => "The original tool did not receive an answer for " + to + "\n"
      + sourceProcess.log() + "\n" + targetProcess.log(), 25000, 250);
  }
  const answer = await read("ltr_readConversation", recipient, { query: "cafe" });
  assert.deepEqual(answer, {
    read: true, text: "1 place mentions \"cafe\" (the rest left out as […]):\n\n**Reservations**\n\nThe café is booked.\n",
  });
  const refused = await read("ltr_readArchived", archivedSession, {});
  assert.deepEqual(refused, {
    failed: "It's archived, and only the conversation that started this work can read it.",
  });
  assert.deepEqual(await read("ltr_readItsOwnWork", startedByReader, {}), {
    read: true, text: "# Archived work\n\n**Your answer**\n\n[The user answered] Use the window table.\n",
  });
  assert.deepEqual(there.agents.prompts(), []);
  assert.deepEqual(await agentUsers(here, sender), []);
});

test("a tool that gives up leaves its letter on the way without waiting", { timeout: 35000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture" }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("gave-up-source"), there = await computer("gave-up-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const sender = "ses_gaveUpSender", recipient = "ses_gaveUpTarget", readTarget = "ses_gaveUpRead";
  here.agents.seed(sender, { title: "Reader", directory: path.join(here.home, "chats") });
  there.agents.seed(recipient, { title: "Reservations", directory: path.join(there.home, "chats") });
  there.agents.seed(readTarget, { title: "Unopened transcript", directory: path.join(there.home, "chats") });
  const sourceProcess = here.start(), targetProcess = there.start();
  const [source, target] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  const logs = () => sourceProcess.log() + "\n" + targetProcess.log();
  await Promise.all([[source, sender], [target, recipient]].map(([resident, session]) =>
    until(async () => (await request(resident, "GET", "kuvo/agents/api/session/" + session)).status === 200,
      "The conversation's agent did not become ready")));
  await until(() => {
    try { return announcedAgents(there.home)[main.key]?.list.some(row => row.session === sender); }
    catch { return false; }
  }, "The destination did not learn the letter's sender");
  const id = "ltr_leaveWithoutWaiting", read = "ltr_cancelRead";
  const { openOneWay, Frame } = await testMail(t);
  let cancelledReadSent = false;
  t.after(relay.intercept(Buffer.from(main.address, "base64url"), Buffer.from(member.address, "base64url"), packet => {
    if (packet.payload[0] === Frame.mail) {
      const mail = JSON.parse(openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 2), Buffer.from(main.key, "base64url")).payload);
      cancelledReadSent ||= mail.letter?.id === read;
    }
    return false;
  }));
  const tool = path.join(here.home, "run/replies");
  const pending = path.join(here.home, "run/outbox/sending");
  const letter = { from: sender, to: recipient, text: "Is the table booked?", peer: member.key, wait: true, at: Date.now() };
  for (const [letterId, contents] of [[id, letter], [read, { ...letter, to: readTarget, read: {} }]]) {
    write(path.join(pending, letterId + ".json"), JSON.stringify(contents));
    write(path.join(tool, letterId + ".gaveup"), "");
  }
  const prompts = await until(async () => { const rows = await agentUsers(there, recipient); return rows.length && rows; },
    () => "The letter never reached the destination\n" + logs(), 15000);
  assert.equal(prompts.length, 1);
  assert.equal(prompts[0].text, `[Message from Reader · ${sender}] (To answer, use send_message to ${sender}.)\n\nIs the table booked?`);
  for (const letterId of [id, read]) {
    await until(() => !fs.existsSync(path.join(pending, letterId + ".json")), "The outbox did not retire " + letterId);
    assert.equal(fs.existsSync(path.join(tool, letterId + ".wait")), false);
    assert.equal(fs.existsSync(path.join(tool, letterId + ".gaveup")), false);
  }
  assert.equal(cancelledReadSent, false, "the cancelled read never crossed the relay");
  // A finished tool can also leave a reply without writing a marker.
  const left = path.join(tool, "ltr_uncollectedAnswer.json");
  write(left, JSON.stringify({ to: sender, from: recipient, name: "Reservations", text: "Yes, it's booked." }));
  const recovered = await until(async () => { const rows = await agentUsers(here, sender); return rows.length && rows; }, "The late reply did not reach the local conversation");
  assert.equal(recovered.length, 1);
  assert.equal(recovered[0].text, `[Message from Reservations · ${recipient}] (To answer, use send_message to ${recipient}.)\n\nYes, it's booked.`);
  assert.ok(!fs.existsSync(left));
});

test("a letter that waits hears the authenticated answer after the sender restarts", {
  timeout: 65000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("waiting-letter-source"), there = await computer("waiting-letter-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const sender = "ses_waitingSender", recipient = "ses_waitingRecipient";
  here.agents.seed(sender, { title: "Trip plans", directory: path.join(here.home, "chats") });
  there.agents.seed(recipient, { title: "Reservations", directory: path.join(there.home, "chats") });
  there.agents.script("Is the train booked?", [
    { until: "reply-after-restart" },
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "The train is booked." } } },
  ]);
  const source = here.start();
  const target = there.start();
  const [src, dst] = await Promise.all([source.ready(), target.ready()]);
  const listed = (computer, peer, session) => {
    try { return announcedAgents(computer.home)[peer.key]?.list?.some(row => row.session === session); }
    catch { return false; }
  };
  await until(() => listed(here, member, recipient) && listed(there, main, sender),
    "The computers did not hear about the other conversations", 15000);
  // Wait until both residents can actually read their conversation, as well as
  // having a saved announcement. An early retry can otherwise take a minute.
  await Promise.all([[src, sender], [dst, recipient]].map(([resident, session]) =>
    until(async () => (await request(resident, "GET", "kuvo/agents/api/session/" + session)).status === 200,
      "The conversation's agent did not become ready")));
  const letter = "ltr_waitForReservations";
  const tool = path.join(here.home, "run/replies", letter);
  const file = path.join(here.home, "run/outbox/sending", letter + ".json");
  const address = Buffer.from(main.address, "base64url");
  const { openOneWay, Frame } = await testMail(t);
  let sent;
  t.after(relay.intercept(address, Buffer.from(member.address, "base64url"), packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const { payload } = openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 2), Buffer.from(main.key, "base64url"));
    if (JSON.parse(payload).letter?.id === letter) sent = packet;
    return false;
  }));
  write(tool + ".alive", "");
  write(file, JSON.stringify({ from: sender, to: recipient, text: "Is the train booked?", peer: member.key, wait: true, at: Date.now() }));
  const conversation = await until(async () => { const rows = await agentUsers(there, recipient); return rows.length && rows; },
    () => "The letter never reached the other computer\n" + source.log() + "\n" + target.log(), 14000);
  assert.equal(conversation.length, 1);
  assert.match(conversation[0].text, /They're waiting for your reply/);
  await until(() => fs.existsSync(tool + ".wait"), "The sender did not save the awaited letter");
  await source.stop();
  await until(() => !relay.has(address), "The stopped sender did not leave the relay");
  const restarted = here.start();
  await restarted.ready();
  await until(() => relay.has(address), () => "The sender did not rejoin the relay\n" + restarted.log());
  fs.utimesSync(tool + ".alive", new Date(), new Date());
  there.agents.go("reply-after-restart");
  const answer = await until(() => {
    const now = new Date();
    fs.utimesSync(tool + ".alive", now, now);
    try { return readJSON(tool + ".json"); } catch { return false; }
  }, "The original tool never heard the answer", 15000, 1000);
  assert.deepEqual(answer, { text: "The train is booked.", to: sender, from: recipient, name: "Reservations" });
  assert.ok(!fs.existsSync(tool + ".wait"));
  assert.ok(!fs.existsSync(file));
  assert.deepEqual(await agentUsers(here, sender), []);

  assert.ok(sent, "The original letter crossed the relay");
  relay.replay(sent);
  const unknown = "ltr_unknownWaiter";
  const unknownReply = path.join(here.home, "run/replies", unknown + ".json");
  write(path.join(here.home, "run/outbox/sending", unknown + ".json"), JSON.stringify({
    from: "ses_unlisted", to: recipient, text: "Is lunch booked?", peer: member.key, wait: true, at: Date.now(),
  }));
  const notAnswerable = await until(() => fs.existsSync(unknownReply) && readJSON(unknownReply),
    "The unlisted sender did not hear that it couldn't receive a reply", 15000);
  assert.deepEqual(notAnswerable, { note: "Its answer can't come back to you: it doesn't know who you are." });
  const receivedUnknown = await until(async () => {
    const users = await agentUsers(there, recipient);
    return users.length >= 2 && users;
  }, "The unknown sender’s letter did not arrive");
  assert.equal(receivedUnknown.length, 2, "Replaying the first letter does not start another turn");
  assert.equal(receivedUnknown.at(-1).text, `[Message from an agent on ${main.name} · unknown] (It can't be answered: who sent it isn't known.)\n\nIs lunch booked?`);

  const route = `kuvo/sessions/${recipient}`;
  const stopped = await request(dst, "POST", route + "/stop", {});
  assert.equal(stopped.status, 200, stopped.text);
  assert.equal(stopped.json.paused, true);
  const waitingID = "ltr_stoppedRecipient";
  const waitingReply = path.join(here.home, "run/replies", waitingID + ".json");
  write(waitingReply.replace(/\.json$/, ".alive"), "");
  write(path.join(here.home, "run/outbox/sending", waitingID + ".json"), JSON.stringify({
    from: sender, to: recipient, text: "Tell me when dinner is booked.", peer: member.key, wait: true, delivery: "queue", at: Date.now(),
  }));
  const paused = await until(() => fs.existsSync(waitingReply) && readJSON(waitingReply),
    "The sender did not hear that the recipient's conversation is stopped", 15000);
  assert.deepEqual(paused, { note: "That conversation is stopped: the user paused it. Your message waits there and goes once they resume it; its answer, if it writes one, comes to you as a message." });
  assert.equal((await agentUsers(there, recipient)).length, 2, "The stopped conversation did not start another turn");
  const queue = await request(dst, "GET", route + "/queue");
  assert.deepEqual(queue.json.waiting.map(row => [row.from, row.text]), [["Trip plans", "Tell me when dinner is booked."]]);
  const resume = await request(dst, "POST", route + "/queue/resume", {});
  assert.equal(resume.status, 200, resume.text);
  const received = await until(async () => (await agentUsers(there, recipient)).find(row => row.text?.endsWith("Tell me when dinner is booked.")),
    "The recipient did not receive the saved letter after resuming");
  assert.equal(received.text, `[Message from Trip plans · ${sender}] (To answer, use send_message to ${sender}.)\n\nTell me when dinner is booked.`);
});

test("pending letters reach a peer in creation order", { timeout: 40000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("ordered-letter-source"), there = await computer("ordered-letter-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const recipient = "ses_orderedRecipient";
  there.agents.seed(recipient, { title: "Reservations", directory: path.join(there.home, "chats") });
  const target = await there.start().ready();
  await until(async () => (await request(target, "GET", "kuvo/agents/api/session/" + recipient)).status === 200,
    "The destination's agent did not become ready");
  const now = Date.now(), folder = path.join(here.home, "run/outbox/sending");
  for (const [index, name] of ["third", "second", "first"].entries()) {
    write(path.join(folder, "ltr_order_" + index + ".json"), JSON.stringify({
      to: recipient, text: name, peer: member.key, wait: false, delivery: "queue", at: now - (index + 1) * 1000,
    }));
  }
  const stale = path.join(folder, "ltr_expiredOrder.json");
  const waiting = path.join(here.home, "run/replies/ltr_expiredOrder");
  write(waiting + ".alive", "");
  write(stale, JSON.stringify({
    to: recipient, text: "An ordinary letter that expired", peer: member.key, wait: true, at: now - 25 * 3600_000,
  }));
  const note = "A saved note after three days.";
  const noteFile = path.join(folder, "ltr_keptOrder.json");
  write(noteFile, JSON.stringify({
    to: recipient, text: note, peer: member.key, wait: false, at: now - 3 * 86400_000,
    note: { from: "Your other computers", words: note, delivery: "queue" },
  }));
  const reconnect = relay.disconnect(Buffer.from(main.address, "base64url"));
  t.after(reconnect);
  await here.start().ready();
  const expired = await until(() => {
    fs.utimesSync(waiting + ".alive", new Date(), new Date());
    return !fs.existsSync(stale) && fs.existsSync(waiting + ".json") && readJSON(waiting + ".json");
  }, "The expired letter did not finish while the relay was down", 15000);
  assert.deepEqual(expired, { failed: "It couldn't get there within 24 hours." });
  assert.ok(fs.existsSync(noteFile));
  assert.deepEqual(await agentUsers(there, recipient), []);
  reconnect();
  const messages = await until(async () => {
    const prompts = await agentUsers(there, recipient);
    return prompts?.length === 4 && prompts;
  }, "The ordered letters did not all arrive", 18000);
  assert.deepEqual(messages.map(prompt => prompt.text.split("\n\n").at(-1)), [note, "first", "second", "third"], JSON.stringify(there.agents.prompts()));
});

test("a letter waits until the recipient is told of its fresh sender", {
  timeout: 75000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("fresh-letter-source"), there = await computer("fresh-letter-destination");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const recipient = "ses_freshLetterTarget";
  there.agents.seed(recipient, { directory: path.join(there.home, "chats") });
  const target = await there.start().ready();
  await until(async () => (await request(target, "GET", "kuvo/agents/api/session/" + recipient)).status === 200,
    "The destination's agent did not become ready");
  const { openOneWay, Frame } = await testMail(t);
  const announcements = [], sentBefore = new Map(), sent = new Set(), sourceAddress = Buffer.from(main.address, "base64url");
  const sourceKey = Buffer.from(main.key, "base64url"), secret = Buffer.alloc(32, 2);
  t.after(relay.intercept(sourceAddress, Buffer.from(member.address, "base64url"), packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const { payload } = openOneWay(packet.payload.subarray(5), secret, sourceKey);
    const mail = JSON.parse(payload);
    if (mail.agents || mail.agentsDelta) {
      announcements.push(mail);
      for (const agent of announcedBy(announcements).at(-1).list ?? []) sentBefore.get(agent.session)?.push("sender");
    }
    if (mail.letter) {
      sent.add(mail.letter.id);
      sentBefore.get(mail.letter.from)?.push("letter");
    }
    return false;
  }));
  // The second resident starts with a saved list that lacks its newest chat.
  for (const trial of [1, 2]) {
    const sender = `ses_freshLetter${trial}`, id = `ltr_freshLetter${trial}`;
    const names = [];
    sentBefore.set(sender, names);
    const options = { title: `Fresh sender ${trial}`, directory: path.join(here.home, "chats"), created: Date.now(), updated: Date.now() };
    const header = path.join(agentFolder(here), sender, "session.json");
    if (trial === 1) here.agents.seed(sender, options);
    else write(header, "{unreadable while being replaced");
    const words = `Can you check build ${trial}?`;
    write(path.join(here.home, "run/outbox/sending", id + ".json"), JSON.stringify({
      from: sender, to: recipient, text: words, peer: member.key, wait: false, at: Date.now(),
    }));
    const source = here.start();
    await source.ready();
    if (trial === 2) {
      // A later senderless letter observes the outbox round while the current
      // conversation's header is unreadable. Repair the header only afterwards.
      const round = `ltr_freshRound${trial}`;
      write(path.join(here.home, "run/outbox/sending", round + ".json"), JSON.stringify({
        to: recipient, text: "A message with no sender.", peer: member.key, wait: false, at: Date.now(),
      }));
      await until(() => sent.has(round), "The outbox did not run while the agent record was unreadable", 18000);
      assert.deepEqual(names, [], `Sender ${trial} must wait for the list`);
      here.agents.seed(sender, options);
    }
    await until(() => names.includes("letter"), "The letter did not follow the sender announcement", 18000);
    assert.equal(names[0], "sender");
    const message = await until(async () => (await agentUsers(there, recipient)).find(row => row.text.endsWith(words)),
      "The letter did not reach its conversation", 15000);
    assert.ok(message.text.startsWith(`[Message from Fresh sender ${trial} · ${sender}]`), message.text);
    await source.stop();
    await until(() => !relay.has(sourceAddress), "The sender did not disconnect");
  }
});

test("only its lead can address an old conversation that is no longer listed", {
  timeout: 45000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("older-letter-target");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const lead = "ses_remoteLead", unrelated = "ses_remoteOther", old = "ses_olderChat", latest = "ses_newestChat";
  const arrived = "ses_unlistedArrival", at = Date.now();
  const directory = path.join(here.home, "chats");
  here.agents.seed(old, { title: "Older delegated conversation", directory,
    metadata: { kuvo: { startedBy: lead, depth: 1 } },
  });
  here.agents.seed(arrived, { title: "Recently moved conversation", directory });
  save("run/moves/ended.json", { mov_unlistedArrival: { as: "switched", at, peer: member.key, sessions: [arrived] } });
  save("run/moves/moved.json", [{ session: arrived, key: main.key, at, arrived: true }]);
  for (let index = 2; index <= 126; index++) {
    const id = index === 126 ? latest : "ses_filler" + index;
    here.agents.seed(id, { title: "Recent conversation " + index, directory, created: index, updated: index });
  }
  const { sealOneWay, openOneWay, readFrame, frame, Frame } = await testMail(t);
  const secret = Buffer.alloc(32, 2), key = Buffer.from(main.key, "base64url"), address = Buffer.from(main.address, "base64url");
  const wire = relay.device(Buffer.alloc(32, 52));
  t.after(() => wire.leave());
  const send = data => {
    const bytes = Buffer.from(JSON.stringify({ ...data, at: Date.now() }));
    wire.send(address, frame(Frame.mail, 0, sealOneWay(bytes, secret, key).message));
  };
  const receive = async () => {
    const packet = readFrame((await wire.next(15000)).subarray(17));
    return packet?.kind === Frame.mail && JSON.parse(openOneWay(packet.body, secret, key).payload);
  };
  const resident = await here.start().ready();
  const list = await until(async () => {
    const mail = await receive();
    return mail?.agents?.list?.some(row => row.session === latest) && mail.agents.list;
  }, "The destination did not announce its recent conversations");
  assert.ok(!list.some(row => row.session === old || row.session === arrived));
  send({ agents: { at: Date.now(), list: [lead, unrelated].map((session, i) =>
    ({ session, name: i ? "Unrelated" : "Lead", kind: "session" })) } });
  await until(async () => {
    const location = await request(resident, "GET", "kuvo/sessions/" + lead + "/location");
    return location.json?.on?.id === member.key;
  }, "The destination did not learn the sender's address");
  const letter = async (id, from, to) => {
    send({ letter: { id, from, to, text: "How is it going?", wait: false, at: Date.now() } });
    return until(async () => {
      const receipt = (await receive())?.delivered;
      return receipt?.id === id && receipt;
    }, "The destination did not acknowledge " + id);
  };
  assert.deepEqual(await letter("ltr_deniedOld", unrelated, old), {
    id: "ltr_deniedOld", ok: false,
    why: "That conversation isn't one this computer lists, nor one you started: write to one that list_agents names.",
  });
  assert.deepEqual(await letter("ltr_allowedOld", lead, old), { id: "ltr_allowedOld", ok: true });
  assert.deepEqual(await letter("ltr_allowedRecent", unrelated, latest), { id: "ltr_allowedRecent", ok: true });
  assert.deepEqual(await letter("ltr_allowedArrival", unrelated, arrived), { id: "ltr_allowedArrival", ok: true });
  assert.deepEqual((await until(async () => { const rows = await agentUsers(here, old); return rows.length && rows; }, "The lead’s letter did not arrive")).map(row => row.text), [
    // (Its starter, from its own marks, as a letter written on this computer says it.)
    `[Message from Lead · ${lead}] (Your starter. To answer, use send_message to ${lead}.)\n\nHow is it going?`,
  ]);
  assert.equal((await until(async () => { const rows = await agentUsers(here, latest); return rows.length && rows; }, "The recent conversation did not receive its letter")).length, 1);
  assert.equal((await until(async () => { const rows = await agentUsers(here, arrived); return rows.length && rows; }, "The moved conversation did not receive its letter")).length, 1);
});

test("an authenticated note's address survives restart and routes later notes", {
  timeout: 50000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("noted-owner");
  const { main, member, spare } = seedPeerSetup(here.home, relay.url, 1, 3);
  const local = "ses_noteReceiver", remote = "ses_unannouncedHome";
  here.agents.seed(local, { title: "Reservations", directory: path.join(here.home, "chats") });
  const { sealOneWay, openOneWay, readFrame, frame, Frame } = await testMail(t);
  const address = Buffer.from(main.address, "base64url"), localKey = Buffer.from(main.key, "base64url");
  const memberDevice = relay.device(Buffer.alloc(32, 52)), spareDevice = relay.device(Buffer.alloc(32, 53));
  t.after(() => { memberDevice.leave(); spareDevice.leave(); });
  const reply = async (device, secret, field, id) => until(async () => {
    const packet = readFrame((await device.next(12000)).subarray(17));
    if (packet?.kind !== Frame.mail) return false;
    const message = JSON.parse(openOneWay(packet.body, Buffer.alloc(32, secret), localKey).payload);
    return message[field]?.id === id && message[field];
  }, "The computer did not send " + field + " for " + id, 15000);
  const incoming = (device, secret, envelope) => {
    const text = Buffer.from(JSON.stringify({ ...envelope, at: Date.now() }));
    device.send(address, frame(Frame.mail, 0, sealOneWay(text, Buffer.alloc(32, secret), localKey).message));
  };
  const first = here.start();
  const resident = await first.ready();
  await until(() => relay.has(address), "The note receiver did not connect");
  await until(async () => (await request(resident, "GET", "kuvo/agents/api/session/" + local)).status === 200,
    "The local conversation did not become ready");
  const now = Date.now(), note = { from: "The computer", words: "Work is on this computer.", delivery: "queue", about: [remote] };
  const sendNote = async (device, secret, id, made) => {
    incoming(device, secret, { letter: { id, to: local, text: note.words, wait: false, at: Date.now(), made, note } });
    assert.deepEqual(await reply(device, secret, "delivered", id), { id, ok: true });
  };
  await sendNote(memberDevice, 2, "ltr_newAddress", now);
  await sendNote(spareDevice, 3, "ltr_olderAddress", now - 60000);
  const homes = path.join(here.home, "run/work/homes.json");
  assert.deepEqual(readJSON(homes)[remote], { key: member.key, at: now });
  const lookup = "ltr_findKnownHome";
  incoming(spareDevice, 3, { letter: { id: lookup, to: remote, text: note.words, wait: false,
    at: Date.now(), made: now, note: { ...note, about: [] } } });
  assert.deepEqual(await reply(spareDevice, 3, "delivered", lookup), {
    id: lookup, ok: false, retry: true, lives: member.key,
    why: "It lives on another computer now: it comes again there.",
  });

  await first.stop();
  await until(() => !relay.has(address), "The note receiver did not disconnect");
  const id = "ltr_followKnownHome";
  const pending = path.join(here.home, "run/outbox/sending", id + ".json");
  write(pending, JSON.stringify({ to: remote, text: "Here is the result.", peer: spare.key, wait: false, at: Date.now(),
    note: { from: "The computer", words: "Here is the result.", delivery: "queue" } }));
  const second = here.start();
  await second.ready();
  const forwarded = await reply(memberDevice, 2, "letter", id);
  assert.equal(forwarded.to, remote);
  assert.equal(forwarded.text, "Here is the result.");
  incoming(spareDevice, 3, { delivered: { id, ok: false, retry: true, lives: main.key } });
  await sendNote(spareDevice, 3, "ltr_forgedReceiptObserved", now - 50000);
  assert.equal(readJSON(homes)[remote].key, member.key);
  incoming(memberDevice, 2, { delivered: { id, ok: false, retry: true, lives: spare.key } });
  await until(() => readJSON(homes)[remote]?.key === spare.key, "The verified redirect was not recorded");
  await until(() => readJSON(pending).peer === spare.key, "The pending note did not follow the redirect");
  await second.stop();
  await until(() => !relay.has(address), "The computer receiving the redirect did not disconnect");
  await here.start().ready();
  assert.equal((await reply(spareDevice, 3, "letter", id)).to, remote);
  incoming(spareDevice, 3, { delivered: { id, ok: true } });
  await until(() => !fs.existsSync(pending), "The forwarded note's receipt was not accepted");
});

test("a letter survives a failed lookup and a restart after agent acceptance", {
  timeout: 60000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("unconfirmed-letter-source"), there = await computer("unconfirmed-letter-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const sender = "ses_unconfirmedSender", recipient = "ses_unconfirmedTarget";
  here.agents.seed(sender, { title: "Reader", directory: path.join(here.home, "chats") });
  const id = "ltr_unconfirmedAcceptance";
  const pending = path.join(here.home, "run/outbox/sending", id + ".json");
  const codec = await testMail(t);
  const outgoing = mailBetween(relay, codec, here, there);
  const incoming = mailBetween(relay, codec, there, here);
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  let first, retry, lastReceipt, acceptedReceipts = 0, blockAccepted = true;
  t.after(relay.intercept(from, to, packet => {
    const letter = outgoing.read(packet)?.letter;
    if (letter?.id === id) first ??= letter;
    return false;
  }));
  t.after(relay.intercept(to, from, packet => {
    const mail = incoming.read(packet);
    const receipt = mail?.delivered;
    if (receipt?.id === id) {
      lastReceipt = receipt;
      if (receipt.retry) retry = receipt;
      if (receipt.ok) {
        acceptedReceipts++;
        if (blockAccepted) return true;
      }
    }
    return false;
  }));
  const sourceProcess = here.start(), targetProcess = there.start();
  const [source, target] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  await Promise.all([
    until(async () => (await request(source, "GET", "kuvo/agents/api/session/" + sender)).status === 200, "The sender did not become ready"),
    until(async () => (await request(target, "GET", "kuvo/info")).status === 200, "The destination did not become ready"),
  ]);
  // The requested conversation has not arrived on the destination yet.
  write(pending, JSON.stringify({ from: sender, to: recipient, text: "Check the live build.", wait: false, peer: member.key, at: Date.now() }));
  await until(() => retry, () => "No retry receipt after a failed lookup " + JSON.stringify(lastReceipt)
    + "\n" + sourceProcess.log() + "\n" + targetProcess.log(), 20000);
  assert.equal(retry.ok, false);
  assert.ok(fs.existsSync(pending));
  assert.equal(hasAgentSession(there, recipient), false);

  const directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(recipient, { title: "Reservations", directory, created: Date.now(), updated: Date.now() });
  await readyToMove(source, recipient, member);
  const move = await request(source, "POST", "kuvo/moves", { kind: "chat", id: recipient, to: member.key, receipt: true });
  assert.equal(move.status, 202, move.text);
  await moveRetired(here, move.json.move.id, () => sourceProcess.log() + "\n" + targetProcess.log());
  assert.equal(hasAgentSession(there, recipient), true);
  // The agent has accepted the input and the recipient's success receipt is
  // lost on the relay: no acknowledgment can reach the source before restart.
  outgoing.send({ letter: first });
  await until(() => lastReceipt?.ok, "The destination did not accept the retried letter");
  const conversation = await until(async () => {
    const rows = await agentUsers(there, recipient);
    return rows.length && rows;
  }, "The accepted letter did not reach the agent");
  assert.ok(fs.existsSync(pending), "The success receipt must be lost before the sender retires its letter");
  assert.equal(conversation.length, 1);
  // The user row is written before the ACP agent sees its prompt. Establish
  // the actual acceptance boundary before a deliberate stop closes its holder.
  // A lost relay acknowledgment after that must not make it run a second time.
  await until(() => there.agents.prompts().some(text => withoutPersonLine(text).endsWith("Check the live build.")),
    () => "The accepted letter did not reach the agent before restart: " + JSON.stringify(there.agents.heard()) + "\n" + targetProcess.log(), 15000);
  assert.equal(there.agents.prompts().filter(text => withoutPersonLine(text).endsWith("Check the live build.")).length, 1);
  assert.ok(fs.existsSync(pending), "The source still has no acknowledgment of the agent's accepted prompt");
  await targetProcess.stop();
  await until(() => !relay.has(to), "The stopped destination stayed on the relay");
  const afterStop = relay.delivered.length;
  const restarted = there.start();
  await restarted.ready();
  // (Where nothing changed, it only says that what it told before still holds.)
  await until(() => toldAgain(here, member, incoming, afterStop)
    && announcedAgents(here.home)[member.key].list.some(agent => agent.session === recipient),
    () => "The source did not hear that the restarted destination has the conversation\n" + restarted.log(), 15000);
  assert.ok(fs.existsSync(pending), "The successful receipt stays blocked until the destination is back");
  const beforeReplay = acceptedReceipts;
  blockAccepted = false;
  outgoing.send({ letter: first });
  await until(() => acceptedReceipts > beforeReplay && !fs.existsSync(pending), () => "The retried letter was not acknowledged " + JSON.stringify(lastReceipt)
    + "\n" + restarted.log(), 15000);
  const after = await agentUsers(there, recipient);
  assert.deepEqual(after.map(row => row.id), [conversation[0].id]);
  // Retrying the same letter after restart cannot give the agent a second prompt.
  await new Promise(resolve => setTimeout(resolve, 500)); // (and no second copy follows)
  assert.equal(there.agents.prompts().filter(text => withoutPersonLine(text).endsWith("Check the live build.")).length, 1,
    "The acknowledged retry must not rerun the prompt:\n" + JSON.stringify(there.agents.heard()) + "\n" + restarted.log());
});

test("temporary refusals leave a peer's letter allowance intact", {
  timeout: 65000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("letter-budget");
  const { main, member, save } = seedPeerSetup(here.home, relay.url);
  const held = "ses_budgetHeld", recipient = "ses_budgetRecipient", unavailable = "ses_budgetUnavailable";
  for (const id of [held, recipient]) {
    here.agents.seed(id, { title: "Reservations", directory: path.join(here.home, "chats") });
  }
  const move = "mov_budgetHold";
  save("run/moves/" + move + ".json", {
    id: move, thing: held, name: "Held conversation", kind: "chat", from: member.key, to: main.key,
    role: "to", stage: "copying", peer: member.key, sessions: [held], started: Date.now(),
    complete: true, setUpAt: Date.now(), safeSwitch: true, twoComputers: true,
  });
  const { sealOneWay, openOneWay, readFrame, frame, Frame } = await testMail(t);
  const secret = Buffer.alloc(32, 2), key = Buffer.from(main.key, "base64url"), address = Buffer.from(main.address, "base64url");
  const wire = relay.device(Buffer.alloc(32, 52));
  t.after(() => wire.leave());
  const resident = await here.start().ready();
  await until(async () => (await request(resident, "GET", "kuvo/agents/api/session/" + recipient)).status === 200,
    "The letter target's agent did not become ready");
  await until(() => relay.has(address), "The target did not connect");
  const send = async (id, to) => {
    const now = Date.now();
    const bytes = Buffer.from(JSON.stringify({ at: now, letter: { id, to, at: now, text: "A message from a peer." } }));
    wire.send(address, frame(Frame.mail, 0, sealOneWay(bytes, secret, key).message));
    return until(async () => {
      const datagram = readFrame((await wire.next(12000)).subarray(17));
      if (datagram?.kind !== Frame.mail) return false;
      const receipt = JSON.parse(openOneWay(datagram.body, secret, key).payload).delivered;
      return receipt?.id === id && receipt;
    }, "The recipient did not answer " + id, 12000);
  };
  // The unavailable conversation has no readable header yet.
  for (let attempt = 0; attempt < 12; attempt++) {
    for (const [id, to] of [["ltr_budgetHeld", held], ["ltr_budgetEngine", unavailable]]) {
      const receipt = await send(id, to);
      assert.deepEqual([receipt.ok, receipt.retry], [false, true], JSON.stringify(receipt));
    }
  }
  for (let index = 0; index < 20; index++) assert.equal((await send("ltr_budgetRun" + index, recipient)).ok, true);
  const limited = await send("ltr_budgetExhausted", recipient);
  assert.deepEqual([limited.ok, limited.retry], [false, true]);
  assert.match(limited.why, /sent a lot of messages/);
  const delivered = await until(async () => { const rows = await agentUsers(here, recipient); return rows.length === 20 && rows; }, "The twenty accepted letters did not all arrive");
  assert.equal(delivered.length, 20);
  assert.deepEqual(await agentUsers(here, held), []);
});

test("a letter whose agent says nothing yet is taken, once and after the one before it", {
  timeout: 65000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("letter-start");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  const recipient = "ses_letterStart";
  here.agents.seed(recipient, { title: "Reservations", directory: path.join(here.home, "chats") });
  const reads = gate => [{ until: gate }, { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Read." } } }];
  here.agents.script("The first letter.", reads("read-first"));
  here.agents.script("The second letter.", reads("read-second"));
  const { sealOneWay, openOneWay, readFrame, frame, Frame } = await testMail(t);
  const secret = Buffer.alloc(32, 2), key = Buffer.from(main.key, "base64url"), address = Buffer.from(main.address, "base64url");
  const wire = relay.device(Buffer.alloc(32, 52));
  t.after(() => wire.leave());
  const resident = await here.start().ready();
  await until(async () => (await request(resident, "GET", "kuvo/agents/api/session/" + recipient)).status === 200,
    "The letter target's agent did not become ready");
  await until(() => relay.has(address), "The target did not connect");
  const send = async (id, text) => {
    const now = Date.now();
    const bytes = Buffer.from(JSON.stringify({ at: now, letter: { id, to: recipient, at: now, text } }));
    wire.send(address, frame(Frame.mail, 0, sealOneWay(bytes, secret, key).message));
    return until(async () => {
      const datagram = readFrame((await wire.next(12000)).subarray(17));
      if (datagram?.kind !== Frame.mail) return false;
      const receipt = JSON.parse(openOneWay(datagram.body, secret, key).payload).delivered;
      return receipt?.id === id && receipt;
    }, "The recipient did not answer " + id, 12000);
  };
  const app = { "x-kuvo-from": "app" };
  const first = await send("ltr_startFirst", "The first letter.");
  assert.equal(first.ok, true, JSON.stringify(first));
  // The second comes before the agent said anything to the first, and begins a turn of its own as that
  // one ends. Then the agent stays silent until after the letter is answered.
  await until(() => here.agents.prompts().length === 1, "The first letter did not reach the agent");
  const answered = send("ltr_startSecond", "The second letter.");
  await until(async () => (await request(resident, "GET", `kuvo/agents/api/session/${recipient}/inbox`, undefined, app)).json?.data.some(row => row.sendNow),
    "The second letter did not wait behind the first");
  here.agents.go("read-first");
  const second = await answered;
  assert.equal(second.ok, true, JSON.stringify(second));
  const queue = await request(resident, "GET", `kuvo/sessions/${recipient}/queue?items=1`, undefined, app);
  assert.equal(queue.status, 200, queue.text);
  assert.doesNotMatch(queue.text, /not confirmed/i);
  here.agents.go("read-second");
  let rows;
  await until(async () => {
    rows = await here.agents.rows(resident, recipient);
    return rows.filter(row => row.type === "idle").length === 2;
  }, () => "The second letter's turn did not end " + JSON.stringify(rows));
  assert.deepEqual(rows.filter(row => row.type === "user").map(row => /The (first|second) letter/.exec(row.text)?.[1]), ["first", "second"]);
  for (const letter of ["The first letter.", "The second letter."]) {
    assert.equal(here.agents.inputs().filter(text => text.includes(letter)).length, 1, JSON.stringify(here.agents.inputs()));
  }
});

test("a refused letter becomes one queued note to the conversation that sent it", {
  timeout: 65000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("refused-letter-source"), there = await computer("refused-letter-target");
  const { main, member, spare } = seedPeerSetup(here.home, relay.url, 1, 3);
  seedPeerSetup(there.home, relay.url, 2, 3);
  const sender = "ses_letterSender", recipient = "ses_letterRecipient";
  here.agents.seed(sender, { directory: path.join(here.home, "chats") });
  there.agents.seed(recipient, { metadata: { "kuvo.archived": true }, directory: path.join(there.home, "chats") });
  const id = "ltr_refusedByOwner", sending = path.join(here.home, "run/outbox/sending");
  const file = path.join(sending, id + ".json");
  const codec = await testMail(t);
  const { sealOneWay, Frame, frame } = codec;
  const incoming = mailBetween(relay, codec, there, here);
  const ownKey = Buffer.from(main.key, "base64url"), address = Buffer.from(main.address, "base64url");
  const rejecting = Buffer.from(member.address, "base64url");
  let receipt;
  const release = relay.intercept(rejecting, address, packet => {
    const delivered = incoming.read(packet)?.delivered;
    if (delivered?.id !== id) return false;
    receipt = delivered;
    return true;
  });
  t.after(release);
  const other = relay.device(Buffer.alloc(32, 53));
  assert.equal(other.address.toString("base64url"), spare.address);
  t.after(() => other.leave());
  const hereProcess = here.start(), targetProcess = there.start();
  const [source, target] = await Promise.all([hereProcess.ready(), targetProcess.ready()]);
  await Promise.all([[source, sender], [target, recipient]].map(([resident, session]) =>
    until(async () => (await request(resident, "GET", "kuvo/agents/api/session/" + session)).status === 200,
      "The conversation's agent did not become ready")));
  write(file, JSON.stringify({ from: sender, to: recipient, text: "Hello", peer: member.key, wait: false, at: Date.now() }));
  await until(() => receipt, "The owner did not refuse the letter", 18000);

  const moveId = "mov_refusalHold", journal = path.join(here.home, "run/moves", moveId + ".json");
  write(journal, JSON.stringify({ id: moveId, thing: sender, name: "Held sender", kind: "chat",
    from: spare.key, to: main.key, peer: spare.key, role: "to", stage: "copying", sessions: [sender],
    started: Date.now(), safeSwitch: true, generation: 1, hash: "A".repeat(43) }));
  const forged = Buffer.from(JSON.stringify({ at: Date.now(), delivered: { id, ok: false, why: "A different computer said no." } }));
  const { message } = sealOneWay(forged, Buffer.alloc(32, 3), ownKey);
  other.send(address, frame(Frame.mail, 0, message));
  release();
  incoming.send({ delivered: receipt });

  const notice = await until(() => fs.readdirSync(sending).find(name =>
    name.endsWith(".json") && name !== path.basename(file)), "No notice was saved for the held sender");
  const savedNotice = readJSON(path.join(sending, notice));
  assert.match(savedNotice.text, /That conversation doesn't take messages/);
  assert.equal(savedNotice.note.delivery, "queue");
  const prompts = () => agentUsers(here, sender);
  assert.equal((await prompts()).length, 0);
  await hereProcess.stop();
  fs.unlinkSync(journal);
  const restarted = here.start();
  const listener = await restarted.ready();
  let queue, location, moves;
  await until(async () => {
    queue = await request(listener, "GET", "kuvo/sessions/" + sender + "/queue");
    location = await request(listener, "GET", "kuvo/sessions/" + sender + "/location");
    moves = await request(listener, "GET", "kuvo/moves");
    return (await prompts()).length;
  }, () => "The sender never heard the reason its letter was refused: " + queue?.text + "\n" +
    location?.text + "\n" + moves?.text + "\n" +
    JSON.stringify(fs.readdirSync(sending).filter(name => name.endsWith(".json")).map(name => readJSON(path.join(sending, name)))) + "\n" + restarted.log(), 18000);
  const line = `Your message to that chat on ${member.name} wasn't delivered`;
  const rows = await prompts();
  assert.equal(rows[0].text, `[Not delivered] ${line}: ${member.name} said "That conversation doesn't take messages."`);
  assert.deepEqual(rows[0].metadata.kuvo.note, { from: "Your other computers", line });
  assert.deepEqual(rows[0].metadata.kuvo.sendResult, {
    outcome: "failed", target: "that chat", words: "It wasn't delivered.",
  });
  assert.ok(!fs.existsSync(file));
  assert.equal(rows.length, 1);
  assert.deepEqual(await agentUsers(there, recipient), []);
});

test("an answer left by a tool reaches the new owner once", {
  timeout: 80000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("late-answer-source"), there = await computer("late-answer-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_lateAnswer", responder = "ses_lateLocalResponder", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { title: "Trip plans", directory });
  here.agents.seed(responder, { title: "Ada", directory });
  const localAnswer = "The table is reserved.";
  here.agents.script("Is the table reserved?", [
    { until: "respond-to-moved-conversation" },
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: localAnswer } } },
  ]);
  const codec = await testMail(t);
  const outgoing = mailBetween(relay, codec, here, there);
  const incoming = mailBetween(relay, codec, there, here);
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  let switching;
  const sentNotes = [], noteReceipts = [];
  const release = relay.intercept(from, to, packet => {
    const mail = outgoing.read(packet);
    if (!mail) return false;
    if (mail.letter?.note) sentNotes.push(mail.letter.id);
    if (mail.move?.op !== "switch") return false;
    switching = mail.move;
    return true;
  });
  t.after(release);
  t.after(relay.intercept(to, from, packet => {
    const delivered = incoming.read(packet)?.delivered;
    if (delivered) noteReceipts.push(delivered);
    return false;
  }));
  const sourceProcess = here.start(), targetProcess = there.start();
  const [source] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  const logs = () => sourceProcess.log() + "\n" + targetProcess.log();
  await until(() => {
    try { return announcedAgents(here.home)[member.key]?.features?.includes("moves.two-computers"); }
    catch { return false; }
  }, () => "The source did not hear the destination's move capability\n" + logs(), 15000);
  await readyToMove(source, session, member);
  await until(() => {
    try {
      const listed = announcedAgents(there.home)[main.key]?.list ?? [];
      return [session, responder].every(id => listed.some(agent => agent.session === id));
    } catch { return false; }
  }, "The source did not announce both local correspondents", 15000);
  const keptReplies = path.join(here.home, "run/replies");
  const sending = path.join(here.home, "run/outbox/sending");
  const local = "ltr_localWaitingAnswer", localTool = path.join(keptReplies, local);
  write(localTool + ".alive", "");
  write(path.join(sending, local + ".json"), JSON.stringify({
    from: session, to: responder, text: "Is the table reserved?", wait: true, at: Date.now(),
  }));
  const conversation = await until(async () => { const rows = await agentUsers(here, responder); return rows.length && rows; }, "The local letter did not reach Ada");
  assert.match(conversation[0].text, /They're waiting for your reply/);
  write(localTool + ".gaveup", "");
  const begun = await request(source, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(begun.status, 202, begun.text);
  await until(() => switching, () => "The destination did not get a held copy\n" + logs(), 15000);
  const reply = path.join(here.home, "run/replies/ltr_lateAnswer");
  const abandonedRead = path.join(here.home, "run/replies/ltr_abandonedRead.json");
  const answer = "The venue is booked.";
  write(reply + ".gaveup", "");
  write(reply + ".json", JSON.stringify({ to: session, from: "ses_scout", name: "Scout", text: answer }));
  write(abandonedRead, JSON.stringify({ read: true, to: session, text: "The transcript." }));
  const heldNotes = [
    ["ltr_lateSessionNews", "[Session failed] The sign-in stopped with an error.",
      { from: "Its sessions", words: "The sign-in stopped with an error.", line: "Sign-in failed", delivery: "queue", about: [responder] }],
    ["ltr_lateAskAnswer", "[The user answered] The user said no to making Site.",
      { from: "Your answer", words: "The user said no to making Site.", line: "You answered: The user said no to making Site.", delivery: "queue" }],
  ];
  for (const [id, text, note] of heldNotes) {
    write(path.join(sending, id + ".json"), JSON.stringify({ to: session, text, note, wait: false, at: Date.now() }));
  }
  await until(() => !fs.existsSync(abandonedRead), "The resident did not process abandoned tool replies");
  here.agents.go("respond-to-moved-conversation");
  await until(() => [keptReplies, sending].some(folder => fs.readdirSync(folder).some(name => {
    if (!name.endsWith(".json")) return false;
    try { return readJSON(path.join(folder, name)).text === localAnswer; }
    catch (error) { if (error.code !== "ENOENT") throw error; return false; }
  })), () => "The local reply did not wait with the held conversation\n" + logs(), 18000);
  assert.equal(readJSON(reply + ".json").text, answer, "The reply is kept while its conversation is held");
  for (const [id] of heldNotes) {
    assert.ok(fs.existsSync(path.join(sending, id + ".json")), "The note stays pending during the hold");
    assert.equal(readJSON(path.join(sending, id + ".json")).note.delivery, "queue");
  }
  assert.deepEqual(hasAgentSession(here, session) ? await agentUsers(here, session) : [], []);
  assert.deepEqual(await agentUsers(there, session), []);
  assert.deepEqual(sentNotes, []);
  release();
  outgoing.send({ move: switching });
  await moveRetired(here, begun.json.move.id, logs);
  await until(async () => !fs.existsSync(reply + ".json") &&
    (await agentUsers(there, session)).some(message => message.text?.includes(answer)),
  "The late answer did not follow the moved chat", 17000);
  const received = (await agentUsers(there, session)).filter(message => message.text?.includes(answer));
  assert.equal(received.length, 1);
  assert.match(received[0].text, /^\[Message from Scout · ses_scout\][^\n]*\n\nThe venue is booked\.$/);
  await until(async () => (await agentUsers(there, session)).some(message => message.text?.includes(localAnswer)),
    "Ada's answer did not follow the moved conversation", 18000);
  const replies = (await agentUsers(there, session)).filter(message => message.text?.includes(localAnswer));
  assert.equal(replies.length, 1);
  assert.equal(replies[0].text, `[Message from Ada · ${responder}] (To answer, use send_message to ${responder}.)\n\n${localAnswer}`);
  for (const [id, text, note] of heldNotes) {
    await until(() => !fs.existsSync(path.join(sending, id + ".json")),
      () => `The new computer did not acknowledge ${id}\n${JSON.stringify(noteReceipts)}\n${logs()}`);
    // A receipt proves the note is in the destination's durable queue;
    // its agent may still be finishing the previous note.
    const delivered = await until(async () => {
      const rows = (await agentUsers(there, session)).filter(message => message.text === text);
      return rows.length && rows;
    }, `The accepted note ${id} did not reach the conversation`);
    assert.equal(delivered.length, 1);
    assert.deepEqual(delivered[0].metadata.kuvo.note, { from: note.from, line: note.line });
  }
  assert.deepEqual(hasAgentSession(here, session) ? await agentUsers(here, session) : [], []);
  assert.ok(!fs.existsSync(reply + ".gaveup"));
});

test("a paused queue moves with its messages in order and resumes the first one", {
  timeout: 65000, skip: (process.platform === "win32" && "The native write gate uses a Unix FIFO") || (!fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture"),
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("paused-queue-source"), there = await computer("paused-queue-destination");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_pausedQueueMove", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { title: "Paused queue", directory });
  const first = "msg_pausedQueueFirst", second = "msg_pausedQueueSecond";
  const heading = "The build is green.", next = "Then read the notes.";
  const queue = "kuvo/sessions/" + session + "/queue";
  const source = here.start(), destination = there.start();
  const [a, b] = await Promise.all([source.ready(), destination.ready()]);
  await readyToMove(a, session, member);
  const stopped = await request(a, "POST", "kuvo/sessions/" + session + "/stop");
  assert.equal(stopped.json?.paused, true, stopped.text);
  const added = await request(a, "POST", queue + "/add",
    { id: first, text: "[Letter] " + heading, from: "Ada", words: heading, kept: true });
  assert.equal(added.json?.waits, true, added.text);
  let released = false, offeredEarly = false, fenced = false;
  const delayed = [];
  const { openOneWay, Frame } = await testMail(t);
  const from = Buffer.from(main.address, "base64url"), to = Buffer.from(member.address, "base64url");
  t.after(relay.intercept(from, to, packet => {
    if (packet.payload[0] !== Frame.mail) return false;
    const move = JSON.parse(openOneWay(packet.payload.subarray(5), Buffer.alloc(32, 2),
      Buffer.from(main.key, "base64url")).payload).move;
    if (move?.op !== "offer") return false;
    if (!released) offeredEarly = true;
    if (fenced) return false;
    delayed.push(packet);
    return true;
  }));
  const draft = {
    id: second, text: next, before: "msg_notPresent",
    files: [{ name: "notes.txt", uri: "data:text/plain;base64,RG9jcyBmaXJzdC4=" }],
  };
  let release;
  // Leave a real prompt claim whose queue write failed. The retry checks
  // that message ID in the engine after admission.
  const other = new DatabaseSync(path.join(here.home, "run/messages/messages.db"));
  t.after(() => { release?.(); if (other.isOpen) other.close(); });
  other.exec("PRAGMA busy_timeout = 5000; CREATE TRIGGER refuse BEFORE INSERT ON message BEGIN SELECT RAISE(FAIL, 'refused'); END");
  const failed = await request(a, "POST", queue + "/add", draft);
  assert.equal(failed.status, 500, failed.text);
  assert.deepEqual(failed.json, { message: "This computer couldn’t save the message. Try sending it again." });
  other.exec("DROP TRIGGER refuse");
  other.close();
  // Hold the message's save after the request has registered its durable
  // write admission.
  release = holdMessages(here.home);
  let finishedWrite;
  const pending = request(a, "POST", queue + "/add", draft)
    .then(response => { finishedWrite = response; return response; });
  const writes = path.join(here.home, "run/move-prompt-writes");
  const prefix = createHash("sha256").update(session).digest("hex") + "-";
  const admitted = await Promise.race([until(() => fs.readdirSync(writes).find(name => name.startsWith(prefix)), "The queue write was not admitted"),
    pending.then(response => assert.fail("The admitted write did not reach the gate: " + response.text))]);
  const move = await request(a, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(move.status, 202, move.text);
  const journal = path.join(here.home, "run/moves", move.json.move.id + ".json");
  await until(() => {
    const row = readJSON(journal);
    return row.stage === "holding" && row.step !== "check";
  }, "The source did not hold the conversation");
  const late = request(a, "POST", queue + "/add", { id: "msg_queueTooLate", text: "Keep this on the source." });
  // The original admission must survive, even if the late request also registers.
  assert.ok(!finishedWrite, `The admitted save already answered ${finishedWrite?.status} ${finishedWrite?.text}`);
  assert.ok(fs.existsSync(path.join(writes, admitted)), "The outstanding save lost its admission");
  assert.equal(offeredEarly, false, "The source offered a copy before the admitted write finished");
  released = true;
  release();
  release = undefined;
  const [kept, rejected] = await Promise.all([pending, late]);
  assert.equal(kept.json?.waits, true, kept.text);
  assert.equal(rejected.status, 409, rejected.text);
  fenced = true;
  for (const packet of delayed) relay.replay(packet);
  await moveRetired(here, move.json.move.id, () => source.log() + "\n" + destination.log(), 45000);
  const old = await request(a, "GET", queue);
  assert.deepEqual(old.json, { paused: false, held: [] });
  assert.equal(savedQueue(here.home, session), undefined);
  const arrived = await request(b, "GET", queue);
  assert.equal(arrived.json?.paused, true, arrived.text);
  assert.deepEqual(arrived.json.waiting.map(item => [item.id, item.from ?? null, item.text, item.files ?? []]),
    [[first, "Ada", heading, []], [second, "Kuvo", next, ["notes.txt"]]]);
  const saved = savedQueue(there.home, session).waiting[1].message;
  assert.ok(saved.text.includes(path.join(there.home, "attachments")));
  assert.ok(!saved.text.includes(path.join(here.home, "attachments")));
  assert.deepEqual(await agentUsers(there, session), []);
  there.agents.script("[Letter] " + heading, [{ until: "first-resumed" }]);
  const resumed = await request(b, "POST", queue + "/resume", {});
  assert.equal(resumed.status, 200, resumed.text);
  await until(async () => (await agentUsers(there, session)).some(message => message.id === first), "The first held message did not resume");
  assert.deepEqual((await agentUsers(there, session)).map(message => message.text), ["[Letter] " + heading]);
  const after = await request(b, "GET", queue);
  assert.deepEqual(after.json?.waiting?.map(item => item.id), [second]);
  there.agents.go("first-resumed");
});

test("a paused agent inbox moves in delivery order with its file", { timeout: 65000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("held-inbox-source"), there = await computer("held-inbox-destination");
  const { member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const session = "ses_heldInboxMove", directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  here.agents.seed(session, { title: "Held work", directory });
  const steer = "msg_inboxSteer", queued = "msg_inboxQueued", waiting = "msg_waitBehindInbox";
  const letter = "[Message from Ada · ses_ada] (To answer, use send_message to ses_ada.)\n\nThe build is green.";
  const data = "data:text/plain;base64,b2s=";
  write(path.join(agentFolder(here), session, "agent.json"), JSON.stringify({
    inbox: [
      { id: queued, delivery: "queue", text: "Also run the tests.", files: [{ data: "b2s=", mime: "text/plain", source: { type: "uri", uri: "file:///gone/log.txt" }, name: "log.txt" }] },
      { id: steer, delivery: "steer", text: letter },
    ],
    inboxHeld: [steer, queued], inboxInTurn: true,
  }));
  const source = here.start(), destination = there.start();
  const [a, b] = await Promise.all([source.ready(), destination.ready()]);
  await readyToMove(a, session, member);
  const base = `kuvo/sessions/${session}`, queue = base + "/queue";
  assert.equal((await request(a, "POST", base + "/stop")).json?.paused, true);
  assert.equal((await request(a, "POST", queue + "/add", { id: waiting, text: "Then the docs." })).json?.waits, true);
  const moved = await request(a, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true });
  assert.equal(moved.status, 202, moved.text);
  await moveRetired(here, moved.json.move.id, () => source.log() + "\n" + destination.log());
  const arrived = await request(b, "GET", queue);
  assert.equal(arrived.json?.paused, true, arrived.text);
  assert.deepEqual(arrived.json.waiting.map(item => [item.id, item.from ?? null, item.text, item.files ?? []]), [
    [steer, "Ada", "The build is green.", []],
    [queued, null, "Also run the tests.", ["log.txt"]],
    [waiting, "Kuvo", "Then the docs.", []],
  ]);
  assert.deepEqual(await agentUsers(there, session), []);
  const [, copied, added] = savedQueue(there.home, session).waiting.map(row => row.message);
  assert.deepEqual(copied.files.map(carried), [{ name: "log.txt", uri: data }]);
  for (const [index, id] of [steer, queued, waiting].entries()) {
    const resumed = await request(b, "POST", queue + "/resume", {});
    assert.equal(resumed.status, 200, resumed.text);
    await until(async () => (await agentUsers(there, session))[index]?.id === id,
      "The moved inbox did not resume " + id, 15000);
  }
  const prompts = await agentUsers(there, session);
  assert.deepEqual(prompts.map(prompt => [prompt.id, prompt.text]), [[steer, letter], [queued, "Also run the tests."], [waiting, added.text]]);
  assert.equal(prompts[1].files.length, 1);
  const file = prompts[1].files[0];
  assert.equal(file.name, "log.txt");
  const uri = file.source?.uri ?? file.uri;
  if (uri?.startsWith("file:")) {
    const opened = await request(b, "GET", "kuvo/file?withMode=1&uri=" + encodeURIComponent(uri));
    assert.equal(opened.status, 200, opened.text);
    assert.deepEqual(opened.bytes, Buffer.from("ok"));
  } else {
    assert.equal(uri, data);
  }
});

test("a missing or unreadable queued payload leaves the conversation on its source", {
  timeout: 125000, skip: !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture",
}, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("queue-payload-source"), there = await computer("queue-payload-target");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const directory = path.join(here.home, "chats");
  const { openOneWay, Frame } = await testMail(t);
  const a = Buffer.from(main.address, "base64url"), b = Buffer.from(member.address, "base64url");
  const key = peer => Buffer.from(peer.key, "base64url");
  const moveFrom = (packet, peer, seed) => packet.payload[0] === Frame.mail &&
    JSON.parse(openOneWay(packet.payload.subarray(5), Buffer.alloc(32, seed), key(peer)).payload).move;
  let frames, alter, restore;
  t.after(relay.intercept(a, b, packet => {
    const move = moveFrom(packet, main, 2);
    if (move) frames.push(move.op);
    return false;
  }));
  t.after(relay.intercept(b, a, packet => {
    if (alter && moveFrom(packet, member, 1)?.op === "arrived") {
      restore = breakMessages(here.home, "id = ?", alter);
      alter = undefined;
    }
    return false;
  }));
  frames = [];
  const source = here.start(), destination = there.start();
  const [resident] = await Promise.all([source.ready(), destination.ready()]);
  for (const [id, item, early, side] of [
    ["ses_queuePayloadGone", "msg_deletedPayload", true],
    ["ses_queuePayloadBeside", "msg_sidePayload", true, "ses_sidePayloadGone"],
    ["ses_queuePayloadCorrupt", "msg_corruptPayload", false],
  ]) {
    here.agents.seed(id, { title: "Queued move", directory, updated: Date.now() });
    if (side) here.agents.seed(side, { title: "Other question", directory, metadata: { kuvo: { sideOf: id } } });
    await readyToMove(resident, id, member);
    const base = "kuvo/sessions/" + (side ?? id);
    const stopped = await request(resident, "POST", base + "/stop");
    assert.equal(stopped.json?.paused, true, stopped.text);
    const queued = await request(resident, "POST", base + "/queue/add", { id: item, text: "Keep this queued prompt." });
    assert.equal(queued.json?.waits, true, queued.text);
    frames = [];
    if (early) restore = breakMessages(here.home, "id = ?", item);
    else alter = item;
    try {
      const begun = await request(resident, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
      if (early) {
        assert.equal(begun.status, 409, begun.text);
        assert.equal(begun.json.message, side
          ? "Its side chat “Other question” has a waiting message Kuvo couldn’t read. Check its queue before moving “Queued move”."
          : "A message waiting for “Queued move” couldn’t be read. Check the queue before trying again.");
      } else {
        assert.equal(begun.status, 202, begun.text);
        const outcome = await until(async () => {
          const reply = await request(resident, "GET", "kuvo/moves/receipt?id=" + begun.json.move.id);
          return reply.json?.state === "failed" && reply.json;
        }, "The conversation was allowed to move with an unreadable queued payload", 15000);
        assert.ok(outcome.message);
      }
      assert.deepEqual([frames.includes("offer"), frames.includes("switch")], [!early, false]);
      assert.ok(hasAgentSession(here, id));
      if (side) assert.ok(hasAgentSession(here, side));
    } finally {
      restore?.();
    }
    assert.deepEqual((await request(resident, "GET", base + "/queue")).json.waiting.map(item => item.id), [item]);
  }
  const root = "ses_childInboxRoot", child = "ses_childInboxChild";
  here.agents.seed(root, { title: "A conversation with a child", directory, updated: Date.now() });
  here.agents.seed(child, { title: "Child with queued work", parent: root, directory, updated: Date.now() });
  await readyToMove(resident, root, member);
  const item = { id: "msg_childInbox", text: "Keep the child busy.", delivery: "queue" };
  for (const fault of ["unpaused", "unavailable"]) {
    const waits = fault === "unavailable" ? [null] : [item];
    saveLine(here.home, child, waits, { held: [item.id], inTurn: true });
    frames = [];
    const move = await request(resident, "POST", "kuvo/moves", { kind: "chat", id: root, to: member.key, receipt: true });
    assert.equal(move.status, 202, move.text);
    const id = move.json.move.id;
    await moveRetired(here, id, () => source.log() + "\n" + destination.log(), 80000);
    const canceled = await request(resident, "GET", "kuvo/moves/receipt?id=" + id);
    assert.equal(canceled.json?.state, "failed", canceled.text);
    assert.equal(frames.includes("offer"), false, fault);
    assert.ok(hasAgentSession(here, root));
    assert.ok(hasAgentSession(here, child));
    assert.ok(!hasAgentSession(there, root) && !hasAgentSession(there, child));
    assert.deepEqual(savedLine(here.home, child), waits);
  }

});

test("a managed attachment moves with both its typed references and its receipt", { timeout: 90000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const source = await computer("attachment-source"), target = await computer("attachment-target");
  const { member } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(target.home, relay.url, 2);
  const session = "ses_attachmentMove", child = "ses_attachmentChild", message = "msg_attachedFile";
  const chats = path.join(source.home, "chats");
  fs.mkdirSync(chats, { recursive: true });
  source.agents.seed(session, { directory: chats });
  source.agents.seed(child, { directory: chats, parent: session });
  const original = path.join(source.home, "attachments", session, "proof space.txt");
  const duplicate = path.join(source.home, "attachments", session, "second", "proof space.txt");
  const macAttachments = path.join(path.dirname(source.home), "Mac Attachments");
  const macOnly = path.join(macAttachments, child, "uploads", "child.lock");
  const outside = path.join(source.home, "export only.txt");
  const heading = "Open these attached files with your tools if you need them:";
  const block = (...files) => `Here is the file.\n<attached-files>\n${heading}\n${files.join("\n")}\n</attached-files>`;
  const fileUrl = file => pathToFileURL(file).href + "?version=1#page";
  const seedRows = (id, rows) => {
    const folder = path.join(agentFolder(source), id);
    const dbFile = path.join(folder, "messages-v1.sqlite");
    if (!fs.existsSync(dbFile)) {
      write(path.join(folder, "messages.json"), JSON.stringify(rows));
      return;
    }
    const db = new DatabaseSync(dbFile);
    try {
      db.exec("PRAGMA busy_timeout=5000; BEGIN; DELETE FROM message;");
      const add = db.prepare("INSERT INTO message(position,id,body) VALUES (?,?,?)");
      rows.forEach((row,index) => add.run(index + 1, row.id, JSON.stringify(row)));
      db.exec("COMMIT");
    } finally { db.close(); }
  };
  const nativeFile = file => ({ name: path.basename(file), mime: "text/plain",
    source: { type: "uri", uri: fileUrl(file) } });
  const seedReference = (paths, childFile = paths[0]) => {
    seedRows(session, [
      { id: "msg_quotedAttachment", type: "assistant", time: { created: 1 }, content: [{ type: "text", text: block(...paths) }] },
      { id: message, type: "user", time: { created: 2 }, text: block(...paths), files: paths.map(nativeFile) },
    ]);
    seedRows(child, [{ id: "msg_childAttachment", type: "user", time: { created: 3 }, files: [nativeFile(childFile)] }]);
  };
  write(outside, "This file stays with the source.");
  seedReference([outside]);
  const sourceProcess = source.start(undefined, { KUVO_MAC_ATTACHMENTS: macAttachments }), targetProcess = target.start();
  const [here] = await Promise.all([sourceProcess.ready(), targetProcess.ready()]);
  await until(() => {
    try { return announcedAgents(source.home)[member.key]?.features?.includes("moves.two-computers"); }
    catch { return false; }
  }, "The source did not hear the destination's move capability", 15000);
  await readyToMove(here, session, member);
  const begin = async description => {
    const reply = await request(here, "POST", "kuvo/moves", { kind: "chat", id: session, to: member.key, receipt: true }, {}, 25000)
      .catch(error => { throw new Error(`Starting the ${description} move: ${sourceProcess.log()}`, { cause: error }); });
    assert.equal(reply.status, 202, reply.text);
    return reply.json.move.id;
  };
  const outcome = id => until(async () => {
    const reply = await request(here, "GET", "kuvo/moves/receipt?id=" + id, undefined, {}, 25000);
    if (reply.json?.state === "done" || reply.json?.state === "failed") return reply.json;
  }, "The move never published an outcome " + id, 30000, 100);
  const exportOnly = await outcome(await begin("export-only"));
  assert.equal(exportOnly.state, "failed");
  assert.match(exportOnly.message, /outside the managed roots/);
  const bytes = "These are the managed bytes.\n";
  write(original, bytes);
  fs.unlinkSync(original);
  seedReference([original]);
  const refused = await outcome(await begin("expired attachment"));
  assert.equal(refused.state, "failed");
  assert.match(refused.message, /attachment.*missing|attachment.*unreadable/i);
  assert.ok(hasAgentSession(source, session));
  assert.equal(agentSessionIds(target).length, 0);

  const payloads = [[original, bytes, session], [duplicate, "Same name, different contents.\n", session],
    [macOnly, "Keep the child's separate attachment.\n", child]];
  for (const [file, contents] of payloads) write(file, contents);
  seedReference([original, duplicate], macOnly);
  const waiting = "msg_attachmentWaiting";
  saveQueue(source.home, session, { paused: true, held: [], userPaused: true, waiting: [{ id: waiting, text: "Here is the file.", message: {
    text: block(original, duplicate),
    metadata: { kuvo: { parts: { words: "Here is the file.", paths: [original, duplicate] } } },
    files: [original, duplicate].map(file => ({ name: path.basename(file), uri: fileUrl(file) })),
  } }] });
  const move = await begin("available attachment");
  const completed = await outcome(move);
  assert.equal(completed.state, "done", JSON.stringify(completed));
  const receipt = readJSON(path.join(target.home, "run/moves/decisions", move + ".json"));
  const relativeOf = (from, owner) => `${owner}/move-${move}/${createHash("sha256").update(from).digest("hex")}/${path.basename(from)}`;
  assert.deepEqual(new Map(receipt.payloads.sessions.map(row => [row.from, row])), new Map(payloads.map(([from, contents, owner]) => [from, {
    from, relative: relativeOf(from, owner), size: Buffer.byteLength(contents), sha256: createHash("sha256").update(contents).digest("base64url"),
  }])));
  const installed = payloads.map(([from, , owner]) => path.join(target.home, "attachments", ...relativeOf(from, owner).split("/")));
  const [first, second, third] = installed;
  assert.notEqual(first, second);
  await sourceProcess.stop();
  for (const [from] of payloads) fs.unlinkSync(from);
  await targetProcess.stop();
  const reopened = await target.start().ready();
  for (const [index, file] of installed.entries()) {
    const opened = await request(reopened, "GET", `kuvo/file?withMode=1&uri=${encodeURIComponent(fileUrl(file))}`);
    assert.equal(opened.status, 200, opened.text);
    assert.equal(opened.text, payloads[index][1]);
  }
  const copied = (await agentUsers(target, session)).find(entry => entry.id === message);
  assert.equal(copied.text, block(first, second));
  assert.deepEqual(copied.files.map(part => part.source.uri), [fileUrl(first), fileUrl(second)]);
  assert.equal((await target.agents.rows(reopened, session)).find(row => row.id === "msg_quotedAttachment").content[0].text, block(original, duplicate));
  assert.equal((await agentUsers(target, child))[0].files[0].source.uri, fileUrl(third));
  const saved = savedQueue(target.home, session).waiting[0].message;
  assert.equal(saved.text, block(first, second));
  assert.deepEqual(saved.files.map(file => carried(file).uri), payloads.slice(0, 2).map(([, contents]) =>
    "data:text/plain;base64," + Buffer.from(contents).toString("base64")));
  assert.deepEqual(saved.metadata.kuvo.parts.paths, [first, second]);
  assert.ok(readJSON(path.join(agentFolder(target), session, "agent.json")).kuvoInstructions["kuvo.moved"].includes("The attachment at " + original + " is at " + first + " now."));
});

test("both residents create and clear the same peer reach files", {
  timeout: 90000, skip: !mixed && "Select both binaries to compare their reach files",
}, async t => {
  const { compare } = await import("./differential/compare.mjs");
  const root = scratch();
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 3 }));
  const here = path.join(root, "here"), peer = path.join(root, "peer");
  const empty = path.join(root, "empty");
  const relay = "ws://127.0.0.1:1";
  const { member, save } = seedPeerSetup(here, relay);
  seedPeerSetup(peer, relay, 2);
  write(path.join(empty, "folder-version.json"), '{"version":23}');
  write(path.join(empty, "run/link.json"), '{"name":"Studio","phones":[]}');
  const binaries = [boxBinary(), boxBinary(mixed)];
  const step = state => ({ method: "GET", path: "kuvo/moves/receipt?id=mov_absent", peerReach: { key: member.key, state } });
  const check = async (home, sequence) => {
    const differences = await compare(home, sequence, ...binaries, { peerSeed: peer });
    assert.deepEqual(differences.filter(line => /^(request |home\/run\/peer-reach)/.test(line)), []);
  };
  await check(empty, [step("absent")]);
  await check(here, [step("away"), step("answered")]);
  // Older readers allow any numeric timestamp. Changing Lab must preserve another entry.
  save("run/peer-reach.json", { kept: 1000.5 });
  save("run/peer-reach-checked.json", { kept: 1100.5 });
  await check(here, [step("away"), step("answered")]);
});

test("a native rollout written after packing is offered again with the new bytes", {
  timeout: 180000, skip: !fs.existsSync(wireFixture),
}, async t => {
  const { computer, relay } = await conformanceBench(t, { agents: true });
  const configure = folder => {
    const root = path.join(folder,"account");standInCodex(root);
    return { CODEX_HOME:path.join(root,".codex"), KUVO_CODEX_ROOT:root };
  };
  const source = await computer("changed-native-source",boxBinary(),configure), target=await computer("changed-native-target",boxBinary(),configure);
  const {main,member}=seedPeerSetup(source.home,relay.url);seedPeerSetup(target.home,relay.url,2);
  const session="ses_nativeChange",native="0198a3c2-1111-4abc-8def-000000000008";
  const chats=path.join(source.home,"chats");fs.mkdirSync(chats,{recursive:true});
  seedCodexSession(source.home,session,{directory:chats,state:{codexThread:native}});
  write(path.join(source.home,"agents/sessions",session,"agent.json"),JSON.stringify({threads:{"codex-cli":{state:{codexThread:native}}}}));
  const relative=path.join("sessions","2025","11","07",`rollout-2025-11-07T00-00-00-${native}.jsonl`);
  const sourceFile=path.join(source.env.CODEX_HOME,relative);
  const original=JSON.stringify({type:"session_meta",payload:{id:native,cwd:chats}})+"\n";
  const later=original+JSON.stringify({type:"event_msg",payload:{type:"task_complete",last_agent_message:"Late native words."}})+"\n";
  write(sourceFile,original);
  const {openOneWay,Frame}=await testMail(t);
  const [from,to]=[main,member].map(peer=>Buffer.from(peer.address,"base64url"));
  const offers=new Set();
  t.after(relay.intercept(from,to,packet=>{
    if(packet.payload[0]!==Frame.mail)return false;
    const {payload}=openOneWay(packet.payload.subarray(5),Buffer.alloc(32,2),Buffer.from(main.key,"base64url"));
    const move=JSON.parse(payload).move;
    if(move?.op==="offer"&&!offers.has(move.generation)){
      offers.add(move.generation);
      if(offers.size===1)write(sourceFile,later);
    }
    return false;
  }));
  const srcProcess=source.start(),targetProcess=target.start();
  const [src]=await Promise.all([srcProcess.ready(),targetProcess.ready()]);
  await readyToMove(src,session,member);
  const begun=await request(src,"POST","kuvo/moves",{kind:"chat",id:session,to:member.key,receipt:true});
  assert.equal(begun.status,202,begun.text);
  await moveRetired(source,begun.json.move.id,()=>srcProcess.log()+"\n"+targetProcess.log(),90000);
  const receipt=await request(src,"GET","kuvo/moves/receipt?id="+begun.json.move.id);
  assert.equal(receipt.json.state,"done",receipt.text);
  assert.deepEqual([...offers],[1,2]);
  assert.equal(fs.readFileSync(path.join(target.env.CODEX_HOME,relative),"utf8"),later);
  assert.equal(fs.readFileSync(sourceFile,"utf8"),later);
});

test("a native conversation with the same portable ID on its destination is left on both computers", {
  timeout: 120000,
},async t=>{
  const {computer,relay}=await conformanceBench(t,{agents:true});
  const source=await computer("native-twin-source"),target=await computer("native-twin-target");
  const {member}=seedPeerSetup(source.home,relay.url);seedPeerSetup(target.home,relay.url,2);
  const id="ses_nativeTwin";
  for(const [machine,body] of [[source,"Source copy."],[target,"Destination copy."]]){
    const directory=path.join(machine.home,"chats");fs.mkdirSync(directory,{recursive:true});
    machine.agents.seed(id,{directory,messages:[{type:"user",id:"msg_twin",text:body,time:{created:1}}]});
  }
  const srcProcess=source.start(),targetProcess=target.start();
  const [src,dest]=await Promise.all([srcProcess.ready(),targetProcess.ready()]);
  await readyToMove(src,id,member);
  // Peer availability can precede the source's own inventory announcement.
  // Wait for local ownership so this tests the destination's collision refusal,
  // rather than the separate cold-start ownership fence.
  let ownership;
  await until(async()=>{
    ownership=await request(src,"GET",`kuvo/data/owner?kind=sessionQueue&id=${id}`,undefined,agentHeaders);
    return ownership.status===200&&ownership.json.owner?.local===true;
  },()=>["The source did not advertise its local copy.",ownership?.text,srcProcess.log(),targetProcess.log()].join("\n"),30000);
  const moved=await request(src,"POST","kuvo/moves",{kind:"chat",id,to:member.key},undefined,90000);
  assert.equal(moved.status,409,[moved.text,srcProcess.log(),targetProcess.log()].join("\n"));
  assert.match(moved.json?.message??"",/already|another conversation/i,[moved.text,ownership?.text,srcProcess.log(),targetProcess.log()].join("\n"));
  assert.equal((await source.agents.rows(src,id)).find(row=>row.id==="msg_twin")?.text,"Source copy.");
  assert.equal((await target.agents.rows(dest,id)).find(row=>row.id==="msg_twin")?.text,"Destination copy.");
});

test("a bot keeps its managed Claude account and native conversation beside a signed-in personal account", {
  timeout:180000,
},async t=>{
  const {computer,relay}=await conformanceBench(t,{agents:true});
  const binary=boxBinary();
  const configure=folder=>claudeEnvironment(binary,path.join(folder,"box"),isolatedEnv(folder),{turns:true,stands:"opus"});
  const source=await computer("managed-bot-source",binary,configure),target=await computer("managed-bot-target",binary,configure);
  const {member}=seedPeerSetup(source.home,relay.url);seedPeerSetup(target.home,relay.url,2);
  const bot="bot_managedMove",id="ses_managedMove",provider="claude-code@work",native="0198a3c2-1111-4abc-8def-000000000009";
  const folder=path.join(source.home,"bots",bot),placed=path.join(target.home,"bots",bot),workspace=path.join(folder,"workspace"),destination=path.join(placed,"workspace");
  write(path.join(source.home,"agents/accounts.json"),JSON.stringify([{kind:"claude",id:"work",label:"Work"}]));
  write(path.join(source.home,"agents/claude/tokens/work.json"),JSON.stringify({token:"stand-in"}));
  const account=path.join(source.home,"agents/claude/accounts/work");
  write(path.join(account,"fixture-signed-in"),"--claudeai");
  write(path.join(account,".credentials.json"),JSON.stringify({claudeAiOauth:{accessToken:"fixture",refreshToken:"fixture"}}));
  write(path.join(account,".claude.json"),JSON.stringify({oauthAccount:{accountUuid:"fixture-work",organizationType:"claude_max"}}));
  write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id:bot,name:"Managed",job:"",model:{providerID:provider,id:"default"},look:{color:"sky",shape:"gem",face:"wink"},created:"2026-10-01T09:00:00Z",updated:"2026-10-01T09:00:00Z"}));
  write(path.join(folder,"via"),"bridge");write(path.join(folder,"session"),id);write(path.join(folder,"directory"),workspace);write(path.join(workspace,"note.txt"),"Managed bot.");
  seedClaudeSession(source.home,id,{directory:workspace,model:"default"});
  const header=path.join(source.home,"agents/sessions",id,"session.json");
  write(header,JSON.stringify({...readJSON(header),model:{providerID:provider,id:"default"},metadata:{kuvo:{bot}}}));
  write(path.join(source.home,"agents/sessions",id,"agent.json"),JSON.stringify({threads:{[provider]:{state:{claudeSession:native,claudeStarted:true}}}}));
  const project=(root,directory)=>path.join(root,"projects",directory.replace(/[^a-zA-Z0-9]/g,"-"));
  const bytes=JSON.stringify({type:"user",cwd:workspace})+"\n";
  write(path.join(project(account,workspace),native+".jsonl"),bytes);
  const srcProcess=source.start(),targetProcess=target.start();
  const [src,dest]=await Promise.all([srcProcess.ready(),targetProcess.ready()]);
  await until(async()=>{
    const places=await request(src,"GET",`kuvo/moves/places?kind=bot&id=${bot}`);
    return places.status===200&&places.json.places.some(place=>place.key===member.key&&place.ok);
  },()=>srcProcess.log()+"\n"+targetProcess.log(),30000);
  const begun=await request(src,"POST","kuvo/moves",{kind:"bot",id:bot,to:member.key,receipt:true});
  assert.equal(begun.status,202,begun.text);
  await moveRetired(source,begun.json.move.id,()=>srcProcess.log()+"\n"+targetProcess.log(),90000);
  const receipt=await request(src,"GET","kuvo/moves/receipt?id="+begun.json.move.id);
  assert.equal(receipt.json.state,"done",receipt.text);assert.equal(receipt.json.note,undefined);
  const answer=await request(dest,"GET",`kuvo/agents/api/session/${id}`,undefined,agentHeaders);
  assert.equal(answer.status,200,answer.text);
  assert.equal((answer.json.data??answer.json).model.providerID,provider);
  assert.equal(readJSON(path.join(placed,"bot.json")).model.providerID,provider);
  assert.equal(readJSON(path.join(target.home,"agents/sessions",id,"agent.json")).threads[provider].state.claudeSession,native);
  const moved = path.join(target.home,"agents/claude/accounts/work");
  assert.equal(fs.existsSync(path.join(moved,".credentials.json")),false);
  assert.equal(fs.readFileSync(path.join(project(moved,destination),native+".jsonl"),"utf8"),bytes);
});

test("a native bot with a transcript over 100 MB goes whole after its relay disconnects", {
  timeout:600000,
},async t=>{
  const {computer,relay}=await conformanceBench(t,{agents:true});
  const binary=boxBinary();
  const configure=folder=>claudeEnvironment(binary,path.join(folder,"box"),isolatedEnv(folder),{turns:true});
  const source=await computer("large-native-source",binary,configure),target=await computer("large-native-target",binary,configure);
  const {main,member}=seedPeerSetup(source.home,relay.url);seedPeerSetup(target.home,relay.url,2);
  const bot="bot_largeMove",id="ses_largeMove",native="0198a3c2-1111-4abc-8def-000000000010";
  const folder=path.join(source.home,"bots",bot),placed=path.join(target.home,"bots",bot),workspace=path.join(folder,"workspace"),destination=path.join(placed,"workspace");
  write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id:bot,name:"Large",job:"",model:{providerID:"claude-code",id:"default"},look:{color:"sky",shape:"gem",face:"wink"},created:"2026-10-01T09:00:00Z",updated:"2026-10-01T09:00:00Z"}));
  write(path.join(folder,"via"),"bridge");write(path.join(folder,"session"),id);write(path.join(folder,"directory"),workspace);write(path.join(workspace,"note.txt"),"Large bot.");
  for(let n=0;n<150;n++)write(path.join(folder,"memory",`topic-${n}.md`),`Topic ${n}\n`);
  seedClaudeSession(source.home,id,{directory:workspace,model:"default"});
  const header=path.join(source.home,"agents/sessions",id,"session.json");
  write(header,JSON.stringify({...readJSON(header),metadata:{kuvo:{bot}}}));
  write(path.join(source.home,"agents/sessions",id,"agent.json"),JSON.stringify({threads:{"claude-code":{state:{claudeSession:native,claudeStarted:true}}}}));
  const project=(machine,directory)=>path.join(machine.env.HOME,".claude","projects",directory.replace(/[^a-zA-Z0-9]/g,"-"));
  const sourceFile=path.join(project(source,workspace),native+".jsonl"),targetFile=path.join(project(target,destination),native+".jsonl");
  fs.mkdirSync(path.dirname(sourceFile),{recursive:true});
  const out=fs.openSync(sourceFile,"w"),hash=createHash("sha256");let size=0;
  try{
    while(size<110_000_000){
      const bytes=Buffer.from(randomBytes(48*1024).toString("base64")+"\n");
      fs.writeSync(out,bytes);hash.update(bytes);size+=bytes.length;
    }
  }finally{fs.closeSync(out);}
  const expected=hash.digest("hex");
  const srcProcess=source.start(),targetProcess=target.start();
  const [src]=await Promise.all([srcProcess.ready(),targetProcess.ready()]);
  await until(async()=>{
    const places=await request(src,"GET",`kuvo/moves/places?kind=bot&id=${bot}`);
    return places.status===200&&places.json.places.some(place=>place.key===member.key&&place.ok);
  },()=>srcProcess.log()+"\n"+targetProcess.log(),30000);
  const begun=await request(src,"POST","kuvo/moves",{kind:"bot",id:bot,to:member.key,receipt:true});
  assert.equal(begun.status,202,begun.text);
  const movement=begun.json.move.id;
  await until(()=>fs.existsSync(path.join(target.home,"run/moves",movement,"got")),()=>srcProcess.log()+"\n"+targetProcess.log(),120000,25);
  const address=Buffer.from(main.address,"base64url");const reconnect=relay.disconnect(address);
  try{await until(()=>!relay.has(address),"The source's relay connection did not close.");}finally{reconnect();}
  await until(()=>relay.has(address),"The source did not reconnect to the relay.",15000);
  await moveRetired(source,movement,()=>srcProcess.log()+"\n"+targetProcess.log(),420000);
  const receipt=await request(src,"GET","kuvo/moves/receipt?id="+movement);
  assert.equal(receipt.json.state,"done",receipt.text);
  assert.equal(fs.statSync(targetFile).size,size);
  const arrived=createHash("sha256"),file=fs.openSync(targetFile,"r"),buffer=Buffer.alloc(256*1024);
  try{let n;while((n=fs.readSync(file,buffer,0,buffer.length,null))>0)arrived.update(buffer.subarray(0,n));}finally{fs.closeSync(file);}
  assert.equal(arrived.digest("hex"),expected);
  assert.equal(fs.readdirSync(path.join(placed,"memory")).length,150);
  assert.equal(fs.existsSync(folder),false);
});

test("native move backups expire their unshared side directory and memory, keeping another conversation’s files", {
  timeout:90000,skip:!fs.existsSync(wireFixture),
},async t=>{
  const {computer,relay}=await conformanceBench(t,{agents:true});
  const binary=boxBinary();
  const configure=folder=>claudeEnvironment(binary,path.join(folder,"box"),isolatedEnv(folder),{turns:true});
  const source=await computer("native-retention",binary,configure);
  const {main,member,save}=seedPeerSetup(source.home,relay.url,1,3);
  const owner=await moveMail(t,relay,main),other=await moveMail(t,relay,main,3);
  const id="mov_nativeLeft",old="ses_nativeLeft",local="ses_nativeShared";
  const directory=path.join(source.home,"chats"),project=path.join(source.env.HOME,".claude","projects",directory.replace(/[^a-zA-Z0-9]/g,"-"));
  fs.mkdirSync(directory,{recursive:true});
  const departed=path.join(project,"0198a3c2-1111-4abc-8def-000000000011.jsonl");
  const sharedNative="0198a3c2-1111-4abc-8def-000000000012",shared=path.join(project,sharedNative+".jsonl");
  const memory=path.join(project,"memory");
  write(departed,"Departed native.\n");write(shared,"Local native.\n");write(path.join(memory,"MEMORY.md"),"Still shared.\n");
  seedClaudeSession(source.home,local,{directory,model:"opus"});
  write(path.join(source.home,"agents/sessions",local,"agent.json"),JSON.stringify({threads:{"claude-code":{state:{claudeSession:sharedNative,claudeStarted:true}}}}));
  const trash=path.join(source.home,"trash",id,old),left=path.join(source.home,"run/moves/left.json");
  write(path.join(trash,"conversation.json"),"[]");
  const bot="bot_retainedNative",botSession="ses_retainedNative",botMove="mov_retainedBot",botDirectory=path.join(source.home,"bots",bot,"workspace");
  const botProject=path.join(source.env.HOME,".claude","projects",botDirectory.replace(/[^a-zA-Z0-9]/g,"-"));
  const botNative="0198a3c2-1111-4abc-8def-000000000013",botFile=path.join(botProject,botNative+".jsonl"),botSide=path.join(botProject,botNative),botMemory=path.join(botProject,"memory"),botTrash=path.join(source.home,"trash",botMove,botSession);
  write(botFile,"Departed bot.\n");write(path.join(botSide,"subagents","task.jsonl"),"{}\n");write(path.join(botMemory,"MEMORY.md"),"Unshared memory.\n");write(path.join(botTrash,"conversation.json"),"[]");
  const at=Date.now()-8*86400000;
  save("run/moves/left.json",[{id,thing:old,kind:"chat",to:member.key,at,sessions:[old],trash,lane:true,left:[{provider:"claude-code",directory,paths:[departed,shared],memory}]},{id:botMove,thing:bot,kind:"bot",to:member.key,at,sessions:[botSession],trash:botTrash,lane:true,left:[{provider:"claude-code",directory:botDirectory,paths:[botFile,botSide],memory:botMemory}]}]);
  const proc=source.start();await proc.ready();
  await other({id,op:"ran",at},false);
  // A round-trip on the same peer orders its preceding message without a sleep.
  const unrelated=await other({id:"mov_otherNativeLeft",op:"arrive",generation:1,hash:"A".repeat(43)});
  assert.equal(unrelated.op,"failed");
  assert.equal(readJSON(left)[0].ranAt,undefined);
  assert.ok(fs.existsSync(departed));assert.ok(fs.existsSync(trash));
  assert.ok(fs.existsSync(botFile)&&fs.existsSync(botSide)&&fs.existsSync(botMemory));
  await owner({id,op:"ran",at},false);
  await owner({id:botMove,op:"ran",at},false);
  await until(()=>!fs.existsSync(trash)&&!fs.existsSync(departed)&&!fs.existsSync(botTrash)&&!fs.existsSync(botFile)&&!fs.existsSync(botSide)&&!fs.existsSync(botMemory),()=>proc.log(),35000);
  assert.equal(fs.readFileSync(shared,"utf8"),"Local native.\n");
  assert.equal(fs.readFileSync(path.join(memory,"MEMORY.md"),"utf8"),"Still shared.\n");
});

test("the move question names each coding agent's native conversation as retained or starting over", {timeout:90000},async t=>{
  const {computer,relay}=await conformanceBench(t,{agents:true});
  const binary=boxBinary(),configure=folder=>claudeEnvironment(binary,path.join(folder,"box"),isolatedEnv(folder),{turns:true});
  const source=await computer("native-inventory-source",binary,configure),target=await computer("native-inventory-target",binary,configure);
  const {member}=seedPeerSetup(source.home,relay.url);seedPeerSetup(target.home,relay.url,2);
  const directory=path.join(source.home,"chats");fs.mkdirSync(directory,{recursive:true});
  const models=[
    ["claude-code","opus",{agent:true}],["codex-cli","gpt-test",{agent:true}],
    ["antigravity","gemini-flash",{startsOver:"Antigravity"}],
    ["cursor","composer-2",{startsOver:"Grok Build"}],
  ];
  // OpenCode's old engine conversation place is gone on Rust; its portable transcript remains,
  // but the native maker starts a new conversation here, like the other non-carried makers.
  models.push(["opencode-go","deepseek-v4.1-flash",{startsOver:"OpenCode"}]);
  for(const [provider,id] of models){
    const session="ses_inventory"+provider.replace(/[^a-z]/g,"");
    seedClaudeSession(source.home,session,{directory,model:id});const header=path.join(source.home,"agents/sessions",session,"session.json");
    write(header,JSON.stringify({...readJSON(header),model:{providerID:provider,id},metadata:{kuvo:{chat:directory}}}));
  }
  const sp=source.start(),tp=target.start(),[src]=await Promise.all([sp.ready(),tp.ready()]);
  for(const [provider,_model,wanted] of models){
    const session="ses_inventory"+provider.replace(/[^a-z]/g,"");
    await until(async()=>{
      const answer=await request(src,"GET",`kuvo/moves/places?kind=chat&id=${session}`);
      return answer.status===200&&answer.json.places.some(place=>place.key===member.key&&place.ok);
    },()=>sp.log()+"\n"+tp.log(),30000);
    const answer=await request(src,"GET",`kuvo/moves/places?kind=chat&id=${session}`);
    assert.deepEqual(answer.json.stays,wanted,answer.text);
    const note=answer.json.places.find(place=>place.key===member.key).confirm.message;
    if(wanted.agent)assert.match(note,/copy of the coding agent.*conversation stays/);
    else assert.ok(note.includes(wanted.startsOver+" starts a new conversation there with what was said so far."),note);
  }
});
for (const change of [{title:"Renamed on the way"},{metadata:{"kuvo.archived":true}}]) test(`a native conversation refuses ${change.title?"rename":"archive"} while its move holds it, then accepts it on the destination`, {
  timeout: 180000, skip: !fs.existsSync(wireFixture),
}, async t => {
  const { computer, relay } = await conformanceBench(t, { agents: true });
  const configure = folder => {
    const root = path.join(folder,"account");standInCodex(root);
    return { CODEX_HOME:path.join(root,".codex"), KUVO_CODEX_ROOT:root };
  };
  const source = await computer("changed-native-source",boxBinary(),configure), target=await computer("changed-native-target",boxBinary(),configure);
  const {main,member}=seedPeerSetup(source.home,relay.url);seedPeerSetup(target.home,relay.url,2);
  const session="ses_nativeChange",native="0198a3c2-1111-4abc-8def-000000000008";
  const chats=path.join(source.home,"chats");fs.mkdirSync(chats,{recursive:true});
  seedCodexSession(source.home,session,{directory:chats,state:{codexThread:native}});
  write(path.join(source.home,"agents/sessions",session,"agent.json"),JSON.stringify({threads:{"codex-cli":{state:{codexThread:native}}}}));
  const relative=path.join("sessions","2025","11","07",`rollout-2025-11-07T00-00-00-${native}.jsonl`);
  const sourceFile=path.join(source.env.CODEX_HOME,relative);
  const original=JSON.stringify({type:"session_meta",payload:{id:native,cwd:chats}})+"\n";
  write(sourceFile,original);
  const outgoing = mailBetween(relay, await testMail(t), source, target);
  const [from, to] = [main, member].map(peer => Buffer.from(peer.address, "base64url"));
  const offers = new Set();
  let held, hold = true;
  t.after(relay.intercept(from, to, packet => {
    const move = outgoing.read(packet)?.move;
    if (move?.op !== "offer") return false;
    offers.add(move.generation);
    held ??= move;
    return hold && move.generation === 1;
  }));
  const srcProcess=source.start(),targetProcess=target.start();
  const [src,dest]=await Promise.all([srcProcess.ready(),targetProcess.ready()]);
  await readyToMove(src,session,member);
  const begun=await request(src,"POST","kuvo/moves",{kind:"chat",id:session,to:member.key,receipt:true});
  assert.equal(begun.status,202,begun.text);
  await until(()=>held,()=>srcProcess.log(),15000);
  const action="kuvo/sessions/"+session+(change.title?"/rename":"/archive"), payload=change.title?change:{archived:true};
  const patched=await request(src,"POST",action,payload,agentHeaders,30000);
  assert.equal(patched.status,409,patched.text);
  // Other mail can pass the offer while the change is refused. Retry the same generation.
  hold = false;
  outgoing.send({ move: held });
  await moveRetired(source,begun.json.move.id,()=>srcProcess.log()+"\n"+targetProcess.log(),90000);
  const receipt=await request(src,"GET","kuvo/moves/receipt?id="+begun.json.move.id);
  assert.equal(receipt.json.state,"done",receipt.text);
  assert.deepEqual([...offers],[1]);
  await readyToMove(dest,session,main);
  const accepted=await request(dest,"POST",action,payload,agentHeaders,30000);assert.equal(accepted.status,200,accepted.text);
  const placed=await request(dest,"GET","kuvo/agents/api/session/"+session,undefined,agentHeaders);assert.equal(placed.status,200,placed.text);
  if(change.title)assert.equal(placed.json.data.title,change.title);else assert.equal(placed.json.data.metadata["kuvo.archived"],true);
  assert.equal(fs.readFileSync(path.join(target.env.CODEX_HOME,relative),"utf8"),original);
  assert.equal(fs.readFileSync(sourceFile,"utf8"),original);
});


for(const quiet of [false,true])test(quiet?"a move keeps Claude's default when its source has not resolved it":"a move keeps Claude's default when the destination account cannot run the concrete model",{
 timeout:120000,
},async t=>{
 const {computer,relay}=await conformanceBench(t,{agents:true});const binary=boxBinary();
 const sourceCatalog=quiet?[]:undefined;
 const targetCatalog=[{value:"default",resolvedModel:"claude-sonnet-5-5",displayName:"Default (recommended)",description:"Sonnet 5.5 · Recommended"},{value:"sonnet",resolvedModel:"claude-sonnet-5-5",displayName:"Sonnet 5.5",description:"Sonnet 5.5 · Everyday"}];
 const configure=folder=>claudeEnvironment(binary,path.join(folder,"box"),isolatedEnv(folder),{turns:true,catalog:folder.endsWith("source")?sourceCatalog:targetCatalog,stands:folder.endsWith("source")?"opus":"sonnet"});
 const source=await computer("alias-source",binary,configure),target=await computer("alias-target",binary,configure);const {member}=seedPeerSetup(source.home,relay.url);seedPeerSetup(target.home,relay.url,2);
 const chats=path.join(source.home,"chats");fs.mkdirSync(chats,{recursive:true});
 const id="ses_nativeAliasFallback",explicit="ses_nativeAliasExplicit";seedClaudeSession(source.home,id,{directory:chats,model:"default"});seedClaudeSession(source.home,explicit,{directory:chats,model:"sonnet"});
 const warm="ses_aliasCatalog";seedClaudeSession(target.home,warm,{directory:path.join(target.home,"chats"),model:"sonnet"});
 if(!quiet)seedClaudeSession(source.home,warm,{directory:chats,model:"default"});
 const a=source.start(),b=target.start();const [src,dest]=await Promise.all([a.ready(),b.ready()]);
 const prime=async (listener,model,missing)=>{
   const r=await request(listener,"POST",`kuvo/agents/api/session/${warm}/prompt`,{id:"msg_aliasCatalog",text:"Hello."},agentHeaders,45000);assert.equal(r.status,200,r.text);
   await until(async()=>{const rows=await request(listener,"GET",`kuvo/agents/api/session/${warm}/message?order=asc`,undefined,agentHeaders);return rows.json?.data?.some(row=>row.type==="idle");},"The catalog warm-up did not end.",45000);
   await until(async()=>{const r=await request(listener,"GET","kuvo/models/offered?refresh=1",undefined,agentHeaders,45000);const models=r.json?.models?.filter(row=>row.providerID==="claude-code")??[];return models.some(row=>row.id===model&&!row.provisional)&&(!missing||!models.some(row=>row.id===missing));},"The actual catalog was not ready.",45000);
 };
 await prime(dest,"sonnet","opus");if(!quiet)await prime(src,"opus");
 for(const [session,expected] of [[id,"default"],[explicit,"sonnet"]]){
   await readyToMove(src,session,member);const begun=await request(src,"POST","kuvo/moves",{kind:"chat",id:session,to:member.key,receipt:true});assert.equal(begun.status,202,begun.text);
   await moveRetired(source,begun.json.move.id,()=>a.log()+"\n"+b.log());
   const read=await request(dest,"GET",`kuvo/agents/api/session/${session}`,undefined,agentHeaders);assert.equal(read.status,200,read.text);assert.equal((read.json.data??read.json).model.id,expected);
 }
});

test("queue and wake-up changes reach the owner after a conversation moves", { timeout: 60000 }, async t => {
  const { computer, relay } = await conformanceBench(t, { agents: true, orderedMessages: true });
  const source = await computer("old-owner"), destination = await computer("new-owner");
  const { member, save } = seedPeerSetup(source.home, relay.url);
  seedPeerSetup(destination.home, relay.url, 2);
  const id = "ses_forwardChanges";
  save("run/moves/moved.json", [{ session: id, key: member.key, at: Date.now(), formatVersion: 0 }]);
  const directory = path.join(destination.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  destination.agents.seed(id, { title: "Moved conversation", directory });
  const [from, to] = await Promise.all([source.start().ready(), destination.start().ready()]);
  const app = { "x-kuvo-from": "app" };
  destination.agents.script("Keep busy", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Working" } } }, "hang"]);
  const sent = await request(to, "POST", `kuvo/sessions/${id}/send`, { id: "msg_busy", words: "Keep busy", delivery: "steer" }, app);
  assert.equal(sent.status, 200, sent.text);
  await until(() => firstTold(destination.agents.prompts()[0], "Keep busy"), "The destination agent did not start.", 20000);
  for (const message of ["msg_A", "msg_B"]) {
    const queued = await request(to, "POST", `kuvo/sessions/${id}/send`, { id: message, words: message, delivery: "queue" }, app);
    assert.equal(queued.status, 200, queued.text);
  }
  await until(async () => {
    const read = await request(from, "GET", `kuvo/data/owner?kind=conversations&id=${id}`, undefined, app);
    return read.json?.owner?.key === member.key && read.json.owner.reachable;
  }, "The old owner never learned the new owner's reach.", 20000);
  await until(async () => {
    try { return announcedAgents(source.home)[member.key]?.features?.includes("data.ownership"); }
    catch { return false; }
  }, "The new owner did not advertise owner writes.", 20000);
  await until(async () => (await request(to, "GET", `kuvo/data/owner?kind=conversations&id=${id}`, undefined, app)).json?.owner?.local === true,
    "The new owner did not list its conversation.", 20000);
  const queue = `kuvo/sessions/${id}/queue`;
  const wakes = `kuvo/wakes/${id}`;
  const post = (path, body = {}) => request(from, "POST", path, body, app);
  const denied = await request(from, "POST", queue + "/hold", {});
  assert.equal(denied.status, 409, denied.text);
  assert.deepEqual(denied.json, { computer: member.key, message: "Open this record on Lab to change it." });
  const reordered = await post(queue + "/reorder", { item: "msg_B", anchor: "msg_A", before: true });
  assert.equal(reordered.status, 200, reordered.text);
  assert.deepEqual(reordered.json.items.map(item => item.id), ["msg_B", "msg_A"]);
  const holdHeaders = { ...app, "x-kuvo-operation": "hold-after-move" };
  const held = await request(from, "POST", queue + "/hold", undefined, holdHeaders);
  assert.equal(held.status, 200, held.text);
  const heldAgain = await request(to, "POST", queue + "/hold", undefined, holdHeaders);
  assert.equal(heldAgain.status, 200, heldAgain.text);
  assert.deepEqual(heldAgain.json, held.json);
  assert.equal((await request(to, "GET", queue)).json.paused, true);
  const resumed = await post(queue + "/resume");
  assert.equal(resumed.status, 200, resumed.text);
  assert.equal((await request(to, "GET", queue)).json.paused, false);
  const scheduled = { due: Math.floor(Date.now()/1000) + 10800, note: "Check the move." };
  const schedule = body => request(from, "POST", wakes, body, { ...app, "x-kuvo-operation": "wake-after-move" });
  const added = await schedule(scheduled);
  assert.equal(added.status, 200, added.text);
  const replay = await schedule(scheduled);
  assert.equal(replay.status, 200, replay.text);
  assert.deepEqual(replay.json.wakes, added.json.wakes, "Retrying one operation adds no second wake-up.");
  const directReplay = await request(to, "POST", wakes, scheduled, { ...app, "x-kuvo-operation": "wake-after-move" });
  assert.equal(directReplay.status, 200, directReplay.text);
  assert.deepEqual(directReplay.json.wakes, added.json.wakes, "Reconnecting directly to the owner uses the same receipt.");
  const conflicting = await schedule({ ...scheduled, note: "Different note" });
  assert.equal(conflicting.status, 409, conflicting.text);
  const listing = await request(to, "GET", wakes);
  assert.equal(listing.status, 200, listing.text);
  assert.equal(listing.json.wakes.length, 1);
  assert.equal(listing.json.wakes[0].note, "Check the move.");
  const paused = await post(wakes + "/pause", { paused: true });
  assert.equal(paused.status, 200, paused.text);
  assert.equal((await request(to, "GET", wakes)).json.paused, true);
  const cancelled = await post(wakes + "/cancel", { wake: listing.json.wakes[0].id });
  assert.equal(cancelled.status, 200, cancelled.text);
  assert.deepEqual((await request(to, "GET", wakes)).json.wakes, []);
});

test("a session that moves goes by what its new computer allows, from its first turn there", { timeout: 300000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("mode-source"), there = await computer("mode-destination");
  const { member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const allows = (box, fullAccess) => write(path.join(box.home, "box/approval.json"), JSON.stringify({ fullAccess, last: "askFirst", since: 10 }));
  allows(here, true);
  allows(there, false);
  const directory = path.join(here.home, "chats");
  fs.mkdirSync(directory, { recursive: true });
  const free = [["read", "*.env"], ["read", "*.env.*"], ["doom_loop", "*"], ["external_directory", "*"]]
    .map(([action, resource]) => ({ action, resource, effect: "allow" }));
  const full = "ses_modeFull", old = "ses_modeOld";
  here.agents.seed(full, { title: "Full Access", directory, permissions: free, metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } });
  // From before there were approvals, and never set to one: where it was, it runs as it ran.
  here.agents.seed(old, { title: "From long ago", directory, permissions: [{ action: "*", resource: "*", effect: "allow" }] });
  const source = here.start(), destination = there.start();
  const logs = () => source.log() + "\n" + destination.log();
  const [a, b] = await Promise.all([source.ready(), destination.ready()]);
  const mode = async (box, id) => {
    const answer = await request(box, "GET", `kuvo/sessions/${id}/approval`);
    assert.equal(answer.status, 200, answer.text);
    return [answer.json.approval, answer.json.effective, answer.json.held?.reason ?? null];
  };
  let turns = 0;
  /** A turn that runs one command: whether the person was asked first. */
  const asked = async (box, at, id) => {
    const text = `Run command ${++turns}`, call = `run${turns}`, message = `msg_mode${turns}`;
    box.agents.script(text, [
      { update: { sessionUpdate: "tool_call", toolCallId: call, kind: "execute", title: "make", status: "pending", rawInput: { CommandLine: "make" } } },
      { ask: ["session/request_permission", { toolCall: { toolCallId: call }, options: [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "no", kind: "reject_once", name: "No" }] }] },
      { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Done." } } },
    ]);
    const sent = await request(at, "POST", `kuvo/agents/api/session/${id}/prompt`, { id: message, text }, agentHeaders, 45000);
    assert.equal(sent.status, 200, sent.text);
    const over = async () => {
      const rows = await box.agents.rows(at, id), start = rows.findIndex(row => row.id === message);
      return start >= 0 && rows.slice(start + 1).some(row => row.type === "idle");
    };
    const ask = await until(async () => (await sessionAsks(at, id))[0] ?? (await over() && "none"), logs, 45000);
    if (ask === "none") return false;
    await answerSessionAsk(at, id, ask.id, { answer: "once" });
    await until(over, logs, 45000);
    return true;
  };
  for (const id of [full, old]) {
    assert.deepEqual(await mode(a, id), ["fullAccess", "fullAccess", null]);
    assert.equal(await asked(here, a, id), false, "It runs on its own where it's allowed to");
  }
  // A watch of the agent's own, set where it may run commands by itself.
  const ran = path.join(here.root ?? path.dirname(here.home), "watch-ran");
  const runs = () => fs.existsSync(ran) ? fs.readFileSync(ran, "utf8").split("\n").filter(line => line.trim()).length : 0;
  const watch = (at, session) => request(at, "POST", "kuvo/agent-tools", { name: "watch_for_change", session,
    arguments: { every: "1h", check: `echo ran >> "${ran}"; echo same`, note: "Say what changed." } }, agentHeaders, 45000);
  const set = await watch(a, full);
  assert.equal(set.json.isError ?? false, false, set.text);
  const kept = box => wakesOf(box.home, full).watches[0];
  // (A due wake-up starts the round, which looks at the watches too, without waiting for the minute.)
  let rounds = 0;
  const due = box => {
    const { letters, every, checks, note, reading } = kept(box);
    const wake = `${Math.floor(Date.now() / 1000) - 5}-Round${++rounds}`;
    setWakes(box.home, full, { wakes: { [wake]: "Look now" }, watches: { [letters]: { every, check: checks, note, next: 0, reading } } });
  };
  due(here);
  await until(() => runs() > 0 && kept(here).reading.last, () => "The watch didn't run.\n" + logs(), 75000);
  const before = runs();
  // (The wake-up is a message to the session: it moves once that's answered.)
  await until(async () => {
    const rows = await here.agents.rows(a, full), at = rows.findIndex(row => JSON.stringify(row).includes("Look now"));
    return at >= 0 && rows.slice(at + 1).some(row => row.type === "idle");
  }, () => "The wake-up wasn't answered.\n" + logs(), 45000);

  for (const id of [full, old]) {
    await readyToMove(a, id, member);
    const moved = await request(a, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true });
    assert.equal(moved.status, 202, moved.text);
    await moveRetired(here, moved.json.move.id, logs, 45000);
    const outcome = readJSON(path.join(here.home, "run/moves", moved.json.move.id + ".outcome.json"));
    assert.equal(outcome.ok, true, outcome.message);
  }
  for (const id of [full, old]) await until(async () => (await request(b, "GET", `kuvo/sessions/${id}/approval`)).status === 200, logs, 20000);
  assert.deepEqual(await mode(b, full), ["fullAccess", "askFirst", "fullAccessOff"]);
  assert.deepEqual(await mode(b, old), ["askFirst", "askFirst", null]);
  for (const id of [full, old]) assert.equal(await asked(there, b, id), true, `${id} asks first on a computer that allows no more`);

  // Its watch came along, and waits there: the session is told why. No new one is set either.
  due(there);
  await until(() => kept(there).reading.waits === "asks" && !kept(there).reading.alert, () => "The watch doesn't wait: " + JSON.stringify(kept(there)) + logs(), 75000);
  await until(async () => (await there.agents.rows(b, full)).some(row => /is paused: its check, .* needs the user's OK on this computer/.test(JSON.stringify(row))),
    () => "The session wasn't told.\n" + logs(), 45000);
  for (const id of [full, old]) {
    const refused = await watch(b, id);
    assert.equal(refused.json.isError, true, refused.text);
  }
  assert.equal(runs(), before, "A watch ran on a computer that doesn't allow it");

  // Full Access confirmed there: what was set to it has it, and the other stays as it is.
  const app = { "x-kuvo-from": "app" };
  const on = await request(b, "PATCH", "kuvo/approval", { fullAccess: true }, app);
  assert.equal(on.status, 200, on.text);
  assert.deepEqual(await mode(b, full), ["fullAccess", "fullAccess", null]);
  assert.equal(await asked(there, b, full), false);
  assert.deepEqual(await mode(b, old), ["askFirst", "askFirst", null]);
  assert.equal(await asked(there, b, old), true);
  due(there);
  await until(() => runs() > before && !kept(there).reading.waits, () => "The watch didn't go on: " + JSON.stringify(kept(there)) + logs(), 75000);

  // And off again: the next turn asks.
  const off = await request(b, "PATCH", "kuvo/approval", { fullAccess: false }, app);
  assert.equal(off.status, 200, off.text);
  assert.equal(await asked(there, b, full), true);
  // Its watch waits again, and the person allows it.
  due(there);
  await until(() => kept(there).reading.waits === "asks", () => "The watch doesn't wait again: " + JSON.stringify(kept(there)) + logs(), 75000);
  const schedule = await request(b, "GET", `kuvo/wakes/${full}`, undefined, app);
  assert.equal(schedule.status, 200, schedule.text);
  const shown = schedule.json.watches[0], ranBefore = runs();
  assert.match(shown.waits.allow.check, /echo ran/);
  const allow = (at, from) => request(at, "POST", `kuvo/wakes/${full}/allow`, { watch: shown.letters, check: shown.waits.allow.check }, from);
  assert.equal((await allow(b, {})).status, 403, "only the person allows it");
  // (An app asks the computer that has it, on whichever one it is itself.)
  assert.equal((await allow(a, app)).status, 404, "another computer allows nothing there");
  assert.equal(kept(there).reading.waits, "asks");
  const allowed = await allow(b, app);
  assert.equal(allowed.status, 200, allowed.text);
  assert.equal(kept(there).reading.waits, undefined);
  due(there);
  await until(() => runs() > ranBefore, () => "The allowed watch doesn't run: " + JSON.stringify(kept(there)) + logs(), 75000);
  assert.equal(await asked(there, b, full), true, "the session itself still asks");
});

// Beta 106 understands project trips from either side. Beta 105 below must
// refuse them or keep the old placement intact.
for (const older of [null, "source", "destination"]) test(
  "a project session goes with a private copy and keeps home untouched" + (older ? " with beta 106 as the " + older : ""),
  { timeout: 90000, skip: !!older && beta106.skip }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("website-home", older === "source" ? await beta106.load() : undefined);
  const there = await computer("website-away", older === "destination" ? await beta106.load() : undefined);
  const { member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const id = "ses_takeAlong", directory = path.join(here.env.HOME, "website");
  fs.mkdirSync(directory);
  write(path.join(directory, "page"), "home");
  write(path.join(directory, ".env"), "local-only");
  here.agents.seed(id, { directory, title: "Work overnight" });
  const from = here.start(), to = there.start();
  const [source, target] = await Promise.all([from.ready(), to.ready()]);
  await readyToMove(source, id, member);
  const places = await request(source, "GET", "kuvo/moves/places?kind=chat&id=" + id);
  assert.equal(places.json.project.name, "website");
  assert.deepEqual(places.json.project.env.files, [".env"]);
  assert.ok(Buffer.byteLength(JSON.stringify(places.json.project)) < 1024);
  const start = { kind: "chat", id, to: member.key, receipt: true };
  assert.equal((await request(source, "POST", "kuvo/moves", start)).status, 409);
  const going = await request(source, "POST", "kuvo/moves", { ...start, project:true, env:false });
  assert.equal(going.status,202,going.text);
  assert.ok(going.json.move.trip);
  assert.equal(going.json.move.going,"away");
  assert.equal(going.json.move.keepOpen,true);
  const move = going.json.move.id;
  const receipt = await until(async () => {
    const response = await request(source,"GET","kuvo/moves/receipt?id=" + move);
    assert.notEqual(response.json?.state,"failed",response.text);
    return response.json?.state === "done" && response.json;
  }, () => [from.log(),to.log()].join("\n"),45000);
  assert.ok(receipt.title);
  assert.equal(receipt.move.keepOpen,false);
  assert.deepEqual(receipt.stays,{files:[".env"],count:1});
  await moveRetired(here,move,()=>[from.log(),to.log()].join("\n"));
  assert.equal((await request(source, "POST", "kuvo/moves/" + move + "/cancel", {})).status, 409);
  const info = readJSON(path.join(agentFolder(there),id,"session.json"));
  assert.ok(!info.metadata?.kuvo?.chat);
  assert.notEqual(info.location.directory,directory);
  assert.equal(fs.readFileSync(path.join(info.location.directory,"page"),"utf8"),"home");
  assert.ok(!fs.existsSync(path.join(info.location.directory,".env")));
  write(path.join(info.location.directory,"page"),"away");
  assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),"home");
  assert.equal(fs.readFileSync(path.join(directory,".env"),"utf8"),"local-only");
});

for (const [version, peer] of [[105, beta105], [106, beta106]]) test("ordinary chats still move in both directions beside beta " + version, {
  skip: peer.skip, timeout: 120000
}, async t => {
  const {computer, relay} = await agentBench(t);
  const here = await computer("new"), there = await computer("old", await peer.load());
  const {main, member} = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  here.agents.seed("ses_toOlder", {directory:path.join(here.home, "chats")});
  there.agents.seed("ses_fromOlder", {directory:path.join(there.home, "chats")});
  const newer = here.start(), older = there.start();
  const [current, old] = await Promise.all([newer.ready(), older.ready()]);
  for (const [from, to, listener, peer, id] of [
    [here, there, current, member, "ses_toOlder"],
    [there, here, old, main, "ses_fromOlder"],
  ]) {
    await readyToMove(listener, id, peer);
    const start = await request(listener, "POST", "kuvo/moves", {kind:"chat", id, to:peer.key, receipt:true});
    assert.equal(start.status, 202, start.text);
    const move = start.json.move.id;
    await moveRetired(from, move, () => newer.log()+older.log(), 35000);
    const receipt = await request(listener, "GET", "kuvo/moves/receipt?id="+move);
    assert.equal(receipt.json.state, "done", receipt.text);
    assert.ok(!hasAgentSession(from,id) && hasAgentSession(to,id));
  }
});

// Beta 105 and 106 don't know black and white: they show such a bot in graphite, change what a person changes
// there, and leave the color with the bot, wherever it lives.
for (const color of ["black", "white"]) for (const [version, peer] of [[105, beta105], [106, beta106]]) test(`a ${color} bot stays ${color} through beta ${version}` + ", changed from there and moved there and back", {
  skip: peer.skip, timeout: 180000
}, async t => {
  const {computer, relay} = await agentBench(t);
  const here = await computer("new"), there = await computer("old", await peer.load());
  const {main, member} = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const bot = "bot_painted1", session = "ses_painted1", at = "2026-10-01T09:00:00Z", app = {"x-kuvo-from": "app"};
  const kit = JSON.parse(fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
  write(path.join(here.home, "bin", "bot-words.json"), JSON.stringify(kit));
  // (That release's own words, which have no black or white.)
  write(path.join(there.home, "bin", "bot-words.json"), JSON.stringify({...kit, looks: {...kit.looks, colors: kit.looks.colors.filter(each => each !== "black" && each !== "white")}}));
  const folder = path.join(here.home, "bots", bot);
  write(path.join(folder, "bot.json"), JSON.stringify({kuvo: 1, id: bot, name: "Snow", job: "", look: {color: "sky", shape: "gem", face: "wink"}, created: at, updated: at}));
  write(path.join(folder, "session"), session);
  write(path.join(folder, "directory"), path.join(folder, "workspace"));
  write(path.join(folder, "MEMORY.md"), "Likes snow.\n");
  fs.mkdirSync(path.join(folder, "workspace"), {recursive: true});
  here.agents.seed(session, {title: "Snow", directory: path.join(folder, "workspace"), metadata: {kuvo: {bot}}});
  const newer = here.start(), older = there.start();
  const [current, old] = await Promise.all([newer.ready(), older.ready()]);
  const logs = () => newer.log() + older.log();
  const kept = home => { const {look, paint, name} = readJSON(path.join(home, "bots", bot, "bot.json")); return {look, paint, name}; };
  const listed = async listener => (await request(listener, "GET", "kuvo/bots")).json;
  const own = async listener => (await listed(listener)).bots.find(each => each.id === bot);
  const far = async listener => (await listed(listener)).elsewhere?.find(each => each.id === bot);
  const plain = {color: "graphite", shape: "gem", face: "wink"};

  const painted = await request(current, "PATCH", "kuvo/bots/" + bot, {look: {...plain, color}}, app);
  assert.equal(painted.status, 200, painted.text);
  assert.deepEqual(painted.json.bot.look, {...plain, paint: color});
  assert.deepEqual(kept(here.home), {look: plain, paint: color, name: "Snow"});

  // The older one lists it in graphite, and its app changes the name and, with the look it has, the shape.
  const seen = await until(async () => { const it = await far(old); return it?.look?.color === "graphite" && it; }, "The older computer never listed the bot in graphite", 60000, 250);
  const {paint: _, ...asSeen} = seen.look;
  assert.deepEqual(asSeen, plain);
  const page = await request(old, "GET", `kuvo/bots/${bot}/page`, undefined, app);
  assert.ok([200, 404].includes(page.status), page.text);
  const changed = await request(old, "PATCH", "kuvo/bots/" + bot, {name: "Snowy", look: {...plain, shape: "bloom"}}, app);
  assert.ok([200, 202].includes(changed.status), changed.text);
  await until(() => kept(here.home).name === "Snowy", "The change made there never arrived\n" + logs(), 60000, 250);
  assert.deepEqual(kept(here.home), {look: {...plain, shape: "bloom"}, paint: color, name: "Snowy"});
  assert.deepEqual((await own(current)).look, {...plain, shape: "bloom", paint: color});

  const move = async (listener, from, to) => {
    await until(async () => (await request(listener, "GET", `kuvo/moves/places?kind=bot&id=${bot}`)).json?.places?.some(place => place.key === to.key && place.ok), "The bot's move did not become available\n" + logs(), 60000);
    const start = await request(listener, "POST", "kuvo/moves", {kind: "bot", id: bot, to: to.key, receipt: true});
    assert.equal(start.status, 202, start.text);
    await moveRetired(from, start.json.move.id, logs, 60000);
    const receipt = await request(listener, "GET", "kuvo/moves/receipt?id=" + start.json.move.id);
    assert.equal(receipt.json.state, "done", receipt.text);
  };
  // It moves there: shown in graphite, changed by its app there, and none of it lost.
  await move(current, here, member);
  const lives = await until(() => own(old), "The older computer never had the bot", 60000, 250);
  assert.equal(lives.look.color, "graphite");
  const there2 = await request(old, "PATCH", "kuvo/bots/" + bot, {name: "Snowdrop", look: {...plain, shape: "dome", face: "happy"}}, app);
  assert.equal(there2.status, 200, there2.text);
  assert.deepEqual(kept(there.home), {look: {...plain, shape: "dome", face: "happy"}, paint: color, name: "Snowdrop"});
  await until(async () => (await far(current))?.name === "Snowdrop", "The bot was never listed from there", 60000, 250);

  await move(old, there, main);
  const home = await until(() => own(current), "The bot never came back", 60000, 250);
  assert.deepEqual([home.name, home.look], ["Snowdrop", {...plain, shape: "dome", face: "happy", paint: color}]);
  assert.equal(fs.readFileSync(path.join(here.home, "bots", bot, "MEMORY.md"), "utf8"), "Likes snow.\n");
});

test("a project move refuses beta 105 before the copy and 105 leaves the trip data alone", {
  skip: beta105.skip, timeout:60000
},async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("new"), there=await computer("old",await beta105.load());
  const {member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_takeLater", directory=path.join(here.env.HOME,"project");
  write(path.join(directory,"file"),"home");
  here.agents.seed(id,{directory});
  const oldId="ses_olderProject", oldFolder=path.join(there.env.HOME,"folder");
  write(path.join(oldFolder,"file"),"there");
  there.agents.seed(oldId,{directory:oldFolder});
  const trip="mov_stillAway";
  const kept=path.join(there.home,"run","trips",trip+".json");
  const marker=JSON.stringify({version:1,ready:true,source:false,folder:oldFolder,sessions:[oldId],trip});
  write(kept,marker);
  here.agents.seed("ses_ready105",{directory:path.join(here.home,"chats")});
  const newer=here.start(),older=there.start();
  const [source,target]=await Promise.all([newer.ready(),older.ready()]);
  await readyToMove(source,"ses_ready105",member);
  const places=await request(source,"GET","kuvo/moves/places?kind=chat&id="+id);
  assert.equal(places.status,200,places.text);
  assert.equal(places.json.places[0].ok,false);
  assert.match(places.json.places[0].why,/needs a newer version/);
  const failed=await request(source,"POST","kuvo/moves",{kind:"chat",id,to:member.key,receipt:true,project:true});
  assert.equal(failed.status,409,failed.text);
  assert.match(failed.json.message,/needs a newer version/);
  assert.equal(failed.json.reason,undefined);
  assert.equal(failed.json.field,undefined);
  const old=await request(target,"GET","kuvo/moves/places?kind=chat&id="+oldId);
  assert.ok(old.status===404 || old.status===409,old.text);
  await older.stop();
  assert.equal(fs.readFileSync(kept,"utf8"),marker);
  assert.ok(hasAgentSession(here,id));
  assert.ok(hasAgentSession(there,oldId));
});

for (const oldSource of [false, true]) for (const peer of [beta105, beta106]) test(
  "a project copied " + (oldSource ? "from" : "to") +
    (peer === beta105 ? " beta 105 stays there on upgrade" : " beta 106 can come home after upgrade"),
  { skip: peer.skip || (peer === beta106 && !fs.existsSync(wireFixture) && "Provide the stored release peer mail fixture"), timeout: 90000 }, async t => {
    const { computer, relay } = await agentBench(t);
    const here = await computer("original"), there = await computer("copy");
    const { main, member } = seedPeerSetup(here.home, relay.url);
    seedPeerSetup(there.home, relay.url, 2);
    const directory = path.join(here.env.HOME, "website");
    write(path.join(directory, "page"), "original");
    write(path.join(here.home, "box/projects.json"), JSON.stringify({
      version: 1, projects: [{ directory, name: "website", id: "prj_web" }]
    }));
    there.agents.seed("ses_online", { directory: path.join(there.home, "chats") });
    const old = await peer.load();
    const source = here.start(oldSource ? old : undefined);
    const target = there.start(oldSource ? undefined : old);
    const [a, b] = await Promise.all([source.ready(), target.ready()]);
    await readyToMove(b, "ses_online", main);
    const started = await request(b, "POST", "kuvo/sessions", {
      project: { from: main.key, source: directory }, model: { providerID: "antigravity", id: "acp-test" }
    }, { "x-kuvo-from": "app" });
    assert.equal(started.status, 200, started.text);
    const id = started.json.session, open = "kuvo/sessions/" + id + "/open?takes=1";
    if (peer === beta106) {
      // 106 already negotiated a return trip. Upgrading either end must keep
      // that same trip and bring back only the edits made away.
      const home = await openTrip(b, id, "home");
      assert.equal(home.computer, main.key);
      assert.ok(home.trip);
      const page = path.join(atTrip(there, id), "page");
      assert.equal(fs.readFileSync(page, "utf8"), "original");
      write(page, "edited on Lab");
      const [restarting, other, row] = oldSource ? [here, there, main] : [there, here, member];
      const incoming = mailBetween(relay, await testMail(t), restarting, other);
      const address = Buffer.from(row.address, "base64url");
      await (oldSource ? source : target).stop();
      await until(() => !relay.has(address), "Beta 106 never disconnected");
      const after = relay.delivered.length;
      const upgraded = await restarting.start().ready();
      // A cached destination can still appear available during restart.
      // Wait for the other computer to hear the new process's announcement.
      await until(() => toldAgain(other, row, incoming, after),
        "The other computer never heard from the upgraded one");
      const resident = oldSource ? b : upgraded;
      assert.deepEqual(await openTrip(resident, id, "home"), home);
      assert.equal(fs.readFileSync(path.join(directory, "page"), "utf8"), "original");
      await tripLeg(there, resident, id, main, true);
      assert.equal(fs.readFileSync(path.join(directory, "page"), "utf8"), "edited on Lab");
      return;
    }
    let row;
    await until(async () => {
      row = (await request(b, "GET", open)).json?.project;
      assert.notEqual(row?.state, "failed", JSON.stringify(row));
      return row?.state === "ready";
    }, () => JSON.stringify(row), 30000);
    const page = path.join(row.directory, "page");
    assert.equal(fs.readFileSync(page, "utf8"), "original");
    write(page, "edited on Lab");
    const words = "This copy was made by an older version. Its files stay on Lab.";
    const check = project => {
      assert.equal(project.shown?.words, words);
      assert.ok(!project.shown.action && !project.home && !project.bringBack);
    };
    // COMPAT(2027-03-11): a 105 app asks its own computer, from either end.
    const refused = await request(oldSource ? a : b, "POST", "kuvo/projects/bring-back", {
      from: member.key, directory: row.directory
    });
    assert.equal(refused.status, 409, refused.text);
    assert.equal(refused.json.message, words);
    if (oldSource) {
      check(row);
    } else {
      let remote;
      await until(async () => {
        remote = await request(a, "GET", open + "&computer=" + member.key, undefined, { "x-kuvo-from": "app" });
        return remote.json?.project?.placement === row.placement;
      }, () => remote.text + source.log() + target.log(), 12000, 200);
      check(remote.json.project);
    }
    await (oldSource ? source : target).stop();
    const upgraded = await (oldSource ? here : there).start().ready();
    const resident = oldSource ? b : upgraded;
    await readyToMove(resident, "ses_online", main);
    check((await request(resident, "GET", open)).json.project);
    assert.equal(fs.readFileSync(page, "utf8"), "edited on Lab");
    assert.equal(fs.readFileSync(path.join(directory, "page"), "utf8"), "original");
    const places = await request(resident, "GET", "kuvo/moves/places?kind=chat&id=" + id);
    assert.equal(places.status, 200, places.text);
    assert.ok(!places.json.places.find(p => p.key === main.key)?.home);
  }
);

test("a project stays home when the chosen computer leaves during the move check", { timeout: 60000 }, async t => {
  const { computer, relay } = await conformanceBench(t, { agents: true, presenceEvents: true });
  const here = await computer("checking-home"), there = await computer("checking-away");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const id = "ses_departure", directory = path.join(here.env.HOME, "folder");
  write(path.join(directory, "page"), "only");
  here.agents.seed(id, { directory });
  const to = there.start();
  const [source] = await Promise.all([here.start().ready(), to.ready()]);
  await readyToMove(source, id, member);
  // Let the question go through, but lose the reply when the destination quits.
  t.after(relay.intercept(Buffer.from(member.address, "base64url"), Buffer.from(main.address, "base64url"), () => true));
  const start = await request(source, "POST", "kuvo/moves", { kind: "chat", id, to: member.key, receipt: true, project: true });
  assert.equal(start.status, 202, start.text);
  const move = start.json.move.id;
  const journal = path.join(here.home, "run/moves", move + ".json");
  await until(() => readJSON(journal).checkSent, "Home never sent the check");
  await to.stop();
  const receipt = await until(async () => {
    const reply = await request(source, "GET", "kuvo/moves/receipt?id=" + move);
    return reply.json?.state === "failed" && reply.json;
  }, () => "Still checking after the destination left: " + JSON.stringify(readJSON(journal)), 15000);
  assert.match(receipt.message, /isn’t connected/);
  await moveRetired(here, move, () => "A check left a move waiting for an offline computer");
  assert.ok(hasAgentSession(here, id));
  assert.ok(!hasAgentSession(there, id));
});

test("a project checks the chosen computer before copying and can be cancelled during the check", {timeout:60000}, async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("checking-home"),there=await computer("checking-away");
  const {main,member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_checkProject",directory=path.join(here.env.HOME,"folder");
  write(path.join(directory,"page"),"only");
  here.agents.seed(id,{directory});
  const from=here.start(),to=there.start();
  const [source]=await Promise.all([from.ready(),to.ready()]);
  await readyToMove(source,id,member);
  await here.agents.holdTurn(id);
  // Hold the answer at the relay so the check cannot race past the three reads.
  const release=relay.intercept(Buffer.from(member.address,"base64url"),Buffer.from(main.address,"base64url"),()=>true);
  t.after(release);
  const line=await openLine(source,"","kuvo/moves/events");
  t.after(()=>line.close());
  assert.equal(line.status,200);
  const events=line.frames();
  assert.deepEqual((await events.next()).value.moves,[]);
  const body={kind:"chat",id,to:member.key,receipt:true,project:true};
  const start=await request(source,"POST","kuvo/moves",body);
  assert.equal(start.status,202,start.text);
  const move=start.json.move.id;
  function checking(row) {
    assert.equal(row.id,move);
    assert.equal(row.phase,"checking");
    assert.equal(row.progress,"Checking "+member.name+"…");
    for (const field of ["title","percent","sent","size"]) assert.equal(row[field],undefined,field);
  }
  checking(start.json.move);
  checking((await request(source,"GET","kuvo/moves")).json.moves.find(m=>m.id===move));
  for (;;) {
    const {value,done}=await events.next();
    assert.equal(done,false);
    const row=value.moves.find(m=>m.id===move);
    if (row) { checking(row); break; }
  }
  const receipt=()=>request(source,"GET","kuvo/moves/receipt?id="+move);
  checking((await receipt()).json.move);
  const cancel=await request(source,"POST","kuvo/moves/"+move+"/cancel",{});
  assert.equal(cancel.status,200,cancel.text);
  release();
  await until(async()=>(await receipt()).json?.state==="failed",()=>from.log()+to.log(),15000);
  assert.equal(here.agents.cancels(id),0);
  assert.ok(!hasAgentSession(there,id));
  assert.ok(!fs.existsSync(path.join(there.home,"run/trips",move+".json")));
  await here.agents.finishTurn(id);
});

test("canceling a project at the step leaves the conversation and files on the source", {timeout:60000},async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("cancel-home"),there=await computer("cancel-away");
  const {member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_cancelProject",directory=path.join(here.env.HOME,"folder");
  write(path.join(directory,"page"),"only");
  here.agents.seed(id,{directory});
  const side="ses_cancelSide";
  here.agents.seed(side,{directory,metadata:{kuvo:{sideOf:id}}});
  const from=here.start(),to=there.start();
  const [source]=await Promise.all([from.ready(),to.ready()]);
  await readyToMove(source,id,member);
  await here.agents.holdTurn(id);
  saveRunning(here.home, { [side]: { commands: Array.from({length:25}, (_,n)=>({
    id:"cmd_"+n, command:"make "+n, started:Date.now(),
  })) } });
  const preview = (await request(source,"GET","kuvo/moves/places?kind=chat&id="+id)).json.project;
  assert.equal(preview.stopCount,25);
  assert.ok(preview.stops.length && preview.stops.every(item=>item.session===side));
  assert.ok(Buffer.byteLength(JSON.stringify(preview))<1024);
  saveRunning(here.home,{});
  const body={kind:"chat",id,to:member.key,receipt:true,project:true};
  const start=await request(source,"POST","kuvo/moves",body);
  assert.equal(start.status,202,start.text);
  const move=start.json.move.id;
  const receipt=()=>request(source,"GET","kuvo/moves/receipt?id="+move);
  await until(async()=>{
    const reply=await receipt();
    assert.notEqual(reply.json.state,"failed",reply.text);
    return reply.json.move?.phase==="step";
  },()=>from.log()+"\n"+to.log(),20000);
  const fence=readJSON(path.join(here.home,"run/moves",move+".json"));
  assert.deepEqual(fence.sessions,[id,side]);
  const prompt=await request(source,"POST",`kuvo/agents/api/session/${side}/prompt`,{id:"msg_tooLate",text:"Stay put"},agentHeaders);
  assert.equal(prompt.status,409,prompt.text);
  const canceled=await request(source,"POST","kuvo/moves/"+move+"/cancel",{});
  assert.equal(canceled.status,200,canceled.text);
  await until(async()=>(await receipt()).json?.state==="failed","cancellation wasn't recorded",15000);
  assert.equal(here.agents.sent("session/cancel").length,0);
  await here.agents.finishTurn(id);
  assert.ok(hasAgentSession(here,id));
  assert.ok(!hasAgentSession(there,id));
  assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),"only");
});

test("a project trip refuses a missing agent before holding anyone, then takes one whole family", {timeout:90000},async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("team-home"),there=await computer("team-away");
  const {member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_teamLead",other="ses_teamOther",stays="ses_otherAgent";
  const directory=path.join(here.env.HOME,"team");
  const secret=randomBytes(48).toString("hex");
  write(path.join(directory,"page"),"first");
  write(path.join(directory,".env"),secret);
  for(const name of [id,other,stays]) here.agents.seed(name,{directory,title:name});
  here.agents.seed("ses_otherSide",{directory,metadata:{kuvo:{sideOf:stays}}});
  seedClaudeSession(here.home,"ses_stuckSide",{directory,model:"default",metadata:{kuvo:{sideOf:"ses_otherSide"}}});
  const from=here.start(),to=there.start();
  const [source]=await Promise.all([from.ready(),to.ready()]);
  await readyToMove(source,id,member);
  await here.agents.holdTurn(id);
  const places=await request(source,"GET","kuvo/moves/places?kind=chat&id="+id);
  assert.deepEqual(places.json.project.sessions.map(s=>s.id).sort(),[other,stays].sort());
  const move = {kind:"chat",id,to:member.key,project:true,env:true,receipt:true};
  const take = withIds => request(source,"POST","kuvo/moves",{...move, with:withIds, envFiles:places.json.project.env.files,envIdentity:places.json.project.env.identity});
  const refused = await take([other, stays]);
  assert.equal(refused.status,202,refused.text);
  await until(async () => {
    const reply = await request(source, "GET", "kuvo/moves/receipt?id=" + refused.json.move.id);
    assert.notEqual(reply.json.move?.phase, "step", "a refused family must never pause");
    if (reply.json.state !== "failed") return false;
    assert.match(reply.json.message, /Claude Code/);
    assert.ok(reply.json.message.includes(stays),reply.text);
    assert.equal(reply.json.reason,"session");
    assert.equal(reply.json.field,stays);
    return true;
  }, () => from.log() + to.log(), 20000);
  await moveRetired(here,refused.json.move.id,()=>from.log()+to.log());
  const kept=await request(source,"GET","kuvo/moves/receipt?id="+refused.json.move.id);
  assert.equal(kept.json.reason,"session");
  assert.equal(kept.json.field,stays);
  const start = await take([other]);
  assert.equal(start.status,202,start.text);
  const receipt=()=>request(source,"GET","kuvo/moves/receipt?id="+start.json.move.id);
  const waitFor=fn=>until(async()=>{
    const reply=await receipt();
    assert.notEqual(reply.json.state,"failed",reply.text);
    return fn(reply.json)&&reply.json;
  },"The project trip stopped",40000);
  await waitFor(row=>row.move?.phase==="step");
  write(path.join(directory,"page"),"last");
  await here.agents.finishTurn(id);
  const done=await waitFor(row=>row.state==="done");
  assert.equal(done.move.keepOpen, false);
  assert.ok(hasAgentSession(there,other));
  await moveRetired(here, start.json.move.id, () => from.log()+to.log());
  assert.ok(!hasAgentSession(here,other));
  assert.equal((await request(source,"POST","kuvo/moves/"+start.json.move.id+"/cancel",{})).status,409);
  assert.equal(there.agents.inputs().filter(text=>text.includes("Continue the work")).length,0);
  assert.ok(hasAgentSession(here,stays) && !hasAgentSession(there,stays));
  const placed=session=>readJSON(path.join(agentFolder(there),session,"session.json")).location.directory;
  const folder=placed(id);
  assert.equal(placed(other),folder);
  assert.equal(fs.readFileSync(path.join(folder,"page"),"utf8"),"last");
  assert.ok(fs.readFileSync(path.join(folder,".env"),"utf8")===secret);
  for(const log of [from.log(),to.log()]) assert.ok(!log.includes(secret));
  for(const home of [here.home,there.home]){
    const top=path.join(home,"run/trips");
    for(const file of fs.readdirSync(top,{recursive:true})){
      if(file.endsWith(".json")) assert.ok(!fs.readFileSync(path.join(top,file)).includes(secret));
    }
  }
});

for (const cancel of [false, true]) test("a project session cut off at the step limit continues once " +
  (cancel ? "at home on Cancel" : "at its destination after restart"), {timeout:90000},async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("step-home"),there=await computer("step-away");
  here.env.KUVO_TEST_SHORT_MOVE_STEP="1";
  here.env.KUVO_TEST_HOLD_TRIP="cut";
  const {member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_stepLimit",directory=path.join(here.env.HOME,"site");
  write(path.join(directory,"page"),"pending");
  here.agents.seed(id,{directory});
  let from=here.start(),to=there.start();
  let [source,target]=await Promise.all([from.ready(),to.ready()]);
  await readyToMove(source,id,member);
  await here.agents.holdTurn(id);
  const start=await request(source,"POST","kuvo/moves",{kind:"chat",id,to:member.key,project:true,receipt:true});
  assert.equal(start.status,202,start.text);
  // The stand-in waits on a file. Let it acknowledge the interrupt once it really arrived.
  await until(() => here.agents.cancelled(id), () => from.log()+to.log(),15000);
  await here.agents.finishTurn(id);
  // Restart between the turn writer recording a real interruption and queueing its continuation.
  const cuts = (await here.agents.rows(source,id)).map(row => row.metadata?.kuvo?.moveCut).filter(Boolean);
  assert.deepEqual(cuts.map(cut => cut.at),["timeout"]);
  assert.ok(!savedQueue(here.home,id)?.waiting?.length);
  const move = start.json.move.id;
  if (cancel) {
    const answer = await request(source,"POST","kuvo/moves/"+move+"/cancel",{});
    assert.equal(answer.status,200,answer.text);
  } else {
    await from.stop();
    delete here.env.KUVO_TEST_HOLD_TRIP;
    from = here.start();
    source = await from.ready();
  }
  await moveRetired(here,move,()=>from.log()+"\n"+to.log(),45000);
  const reply=await request(source,"GET","kuvo/moves/receipt?id="+move);
  assert.equal(reply.json.state,cancel ? "failed" : "done",reply.text);
  const owner = cancel ? here : there;
  const continued = place => place.agents.inputs().filter(text=>text.includes("Continue the work"));
  await until(()=>continued(owner).length,"The interrupted turn did not go on",15000);
  const rows=await owner.agents.rows(cancel ? source : target,id);
  assert.ok(rows.some(row=>row.type==="user"&&row.text?.includes("fixture-turn-")));
  assert.equal(continued(owner).length,1);
  assert.equal(continued(cancel ? there : here).length,0);
});


// Interrupt an actual return at the receiver's durable decision. A switch
// that's still waiting for its receipt leaves the visiting copy on the sender.
for (const mode of ["beta 105", "beta 106", "disk away", "later landing", "lost return input"]) {
  test("a decided project return survives "+mode, {
    skip: mode === "beta 105" ? beta105.skip : mode === "beta 106" && beta106.skip, timeout:150000
  },async t=>{
    const {computer,relay}=await agentBench(t);
    const here=await computer("receiver"),there=await computer("visitor");
    const {main,member}=seedPeerSetup(here.home,relay.url);
    seedPeerSetup(there.home,relay.url,2);
    const id="ses_comingHome",side="ses_busySide",next="ses_laterHome";
    const directory=path.join(here.env.HOME,"project"),page=path.join(directory,"page");
    const lost=mode==="lost return input",second=mode==="later landing",disk=mode==="disk away";
    here.env.KUVO_TEST_HOLD_TRIP=second ? "landed:"+id : "activation";
    there.env.KUVO_TEST_SHORT_MOVE_STEP="1";
    write(page,"original");
    here.agents.seed(id,{directory});
    here.agents.seed(side,{directory,metadata:{kuvo:{sideOf:id}}});
    if(second||lost)here.agents.seed(next,{directory});
    let from=here.start();
    const to=there.start(),logs=()=>from.log()+"\n"+to.log();
    let [home,away]=await Promise.all([from.ready(),to.ready()]);
    await readyToMove(home,id,member);
    const take=await request(home,"POST","kuvo/moves",{kind:"chat",id,to:member.key,project:true,
      receipt:true,with:second||lost?[next]:[]});
    assert.equal(take.status,202,take.text);
    await moveRetired(here,take.json.move.id,logs,30000);
    const visitor=atTrip(there,id);
    write(path.join(visitor,"page"),"night");
    await readyToMove(away,id,main);
    if(disk)await there.agents.holdTurn(side);
    const back=await request(away,"POST","kuvo/moves",{kind:"chat",id,to:main.key,project:true,receipt:true});
    assert.equal(back.status,202,back.text);
    const move=back.json.move.id;
    if(disk){
      await until(()=>there.agents.cancelled(side),logs,20000);
      await there.agents.finishTurn(side);
    }
    const journal=path.join(here.home,"run/moves",move+".json");
    const decided=path.join(here.home,"run/moves/decisions",move+".json");
    const status=()=>request(away,"GET","kuvo/moves/receipt?id="+move);
    await until(()=>fs.existsSync(journal)&&readJSON(journal).activation,logs,30000);
    assert.ok(hasAgentSession(here,side));
    assert.ok(!fs.existsSync(decided));
    if(second){
      const landing=path.join(here.home,"run/trips",move,"landing/state.json");
      await until(()=>fs.existsSync(landing)&&readJSON(landing).phase==="Done",logs,15000);
      assert.equal(fs.readFileSync(page,"utf8"),"night");
      write(path.join(visitor,"day"),"newer");
      await tripLeg(there,away,next,main,true);
      assert.equal(fs.readFileSync(path.join(directory,"day"),"utf8"),"newer");
    }
    await from.stop();
    delete here.env.KUVO_TEST_HOLD_TRIP;
    let preserved=true;
    if(mode==="beta 105"){
      const before=fs.readFileSync(journal);
      const old=here.start(await beta105.load());
      const previous=await old.ready();
      const seen=await until(async()=>{
        const report=await request(previous,"GET","kuvo/moves");
        return (report.status!==200||!fs.existsSync(journal))&&report;
      },()=>old.log(),15000);
      if(seen.status!==200){
        assert.match(seen.text,/format version 2/i);
        const blocked=await request(previous,"POST","kuvo/agents/api/session/"+side+"/prompt",
          {id:"msg_beforeUpgrade",text:"Should stay held"},agentHeaders);
        assert.ok(blocked.status>=400,blocked.text);
      }
      await old.stop();
      preserved=fs.existsSync(journal)&&before.equals(fs.readFileSync(journal))&&!fs.existsSync(decided);
      t.diagnostic("beta 105 read "+seen.status+", decision "+fs.existsSync(decided)+", unchanged journal "+preserved+
        ", page "+fs.readFileSync(page,"utf8")+", source "+(await status()).json.state);
    }
    if(lost)fs.unlinkSync(path.join(here.home,"run/trips",move,"visitor"));
    const point=()=>readJSON(path.join(visitor,"..","visitor"));
    const prior=point();
    if(disk)fs.renameSync(directory,directory+"-away");
    // 106 can finish the pending return itself. 105 must leave it for the upgrade.
    from=here.start(mode === "beta 106" ? await beta106.load() : undefined);
    home=await from.ready();
    await moveRetired(there,move,logs,20000);
    const result=await status();
    assert.equal(result.json.state,"done",result.text);
    assert.ok(preserved,"beta 105 completed the switch before the files were admitted");
    assert.ok(hasAgentSession(here,id)&&hasAgentSession(here,side));
    assert.ok(!fs.existsSync(journal));
    if(second)assert.deepEqual(point(),prior,"a late receipt must not move the visitor back");
    if(lost){
      assert.equal(fs.readFileSync(page,"utf8"),"original");
      assert.deepEqual(point(),prior,"a switch alone cannot advance the shared copy");
      await tripLeg(there,away,next,main,true);
      assert.equal((await openTrip(home,next,"landing")).state,"landed");
    }
    if(disk){
      const waits=await openTrip(home,id,"landing");
      assert.equal(waits.state,"waits");
      assert.deepEqual(waits.actions.map(a=>a.id),["retry","separateFolder"]);
      const continued=()=>here.agents.inputs().filter(text=>text.includes("Continue the work"));
      assert.equal(continued().length,0);
      assert.ok(savedQueue(here.home,side)?.waiting?.length,"the side chat must stay queued with its parent");
      fs.renameSync(directory+"-away",directory);
      const retry=await request(home,"POST","kuvo/landings/"+move+"/action",{action:"retry"});
      assert.equal(retry.status,200,retry.text);
      await until(()=>continued().length,logs,20000);
      assert.equal(continued().length,1);
    }
    assert.equal(fs.readFileSync(page,"utf8"),"night");
    if(second)assert.equal(fs.readFileSync(path.join(directory,"day"),"utf8"),"newer");
  });
}

const previousDebug = process.env.KUVO_CONFORMANCE_PREVIOUS_DEBUG_BOX_BIN;
test("the previous debug build can reopen a project sent between two newer computers and keeps unfamiliar records", {
  skip: !previousDebug && "The stand-in agent needs a debug build of the previous release. Set KUVO_CONFORMANCE_PREVIOUS_DEBUG_BOX_BIN for this system.",
  timeout: 90000,
}, async t => {
  const previous = await previousDebugBox(previousDebug);
  const { computer, relay } = await agentBench(t);
  const here = await computer("before-downgrade"), there = await computer("after-downgrade");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const directory = path.join(here.env.HOME, "project");
  const id = "ses_downgrade";
  write(path.join(directory, "page"), "before leaving");
  here.agents.seed(id, { directory });
  const from = here.start(), to = there.start();
  const [source] = await Promise.all([from.ready(), to.ready()]);
  await readyToMove(source, id, member);
  const start = await request(source, "POST", "kuvo/moves", {
    kind: "chat", id, to: member.key, project: true, receipt: true
  });
  assert.equal(start.status, 202, start.text);
  const {trip, id: move} = start.json.move;
  await moveRetired(here, move, () => "The copy has not switched");
  await Promise.all([from.stop(),to.stop()]);
  const folder = readJSON(path.join(agentFolder(there), id, "session.json")).location.directory;
  const at = path.join(there.home, "run/trips", trip);
  const marker = fs.readFileSync(at + ".json");
  const before = fs.readFileSync(path.join(at, "base.json"));
  const placement = path.join(there.home, "box/placements.json");
  write(placement, JSON.stringify({ formatVersion: 1, placements: [
    { id:"plc_older", from: main.key, name:"project", source:directory, state:"ready", directory:folder, trip }
  ]}));
  const journal = path.join(there.home, "run/moves/mov_held.json");
  write(journal, JSON.stringify({id:"mov_held", kind:"chat", thing:"ses_held", name:"Other", from:main.key,
    to:member.key, role:"to", stage:"copying", sessions:["ses_held"], formatVersion:0, peer:main.key,
    started:Date.now(), complete:true, setUpAt:Date.now(), trip:{id:trip}}));
  const old = there.start(previous);
  const oldResident = await old.ready();
  const page = await request(oldResident, "GET", "kuvo/sessions/" + id + "/open");
  assert.equal(page.status, 200, page.text);
  assert.equal(fs.readFileSync(path.join(folder,"page"),"utf8"), "before leaving");
  await old.stop();
  assert.deepEqual(fs.readFileSync(at + ".json"), marker);
  assert.deepEqual(fs.readFileSync(path.join(at, "base.json")), before);
  assert.equal(readJSON(placement).placements[0].trip,trip);
  assert.deepEqual(readJSON(journal).trip, {id:trip});
});

for (const [mode, title] of [
  ["step", "a project pause ignores first words and cuts only after the tool finishes"],
  ["early", "a tool finishing between stepUntil and the move wait is remembered"],
  ["steer", "a project move carries untaken personal steers once in order behind the cut"],
]) test(title, {timeout: 60000}, async t => {
  const {computer, relay} = await agentBench(t);
  const here = await computer("step-source"), there = await computer("step-target");
  const {member} = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const id = "ses_stepTool", directory = path.join(here.env.HOME, "site");
  write(path.join(directory, "page"), "pending");
  here.agents.seed(id, {directory});
  if (mode === "early") here.env.KUVO_TEST_SHORT_MOVE_STEP = "1";
  const from = here.start(), to = there.start(), log = () => from.log() + to.log();
  const [source, target] = await Promise.all([from.ready(), to.ready()]);
  await readyToMove(source, id, member);
  const text = "Observe a whole step";
  here.agents.script(text, [
    { until: "first-words" },
    { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Starting now." } } },
    { update: { sessionUpdate: "tool_call", toolCallId: "building", title: "Build", kind: "other", status: "in_progress", rawInput: {} } },
    { until: "finish-step" },
    { update: { sessionUpdate: "tool_call_update", toolCallId: "building", status: "completed", rawOutput: "Built." } },
    ...(mode === "early" ? [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Build finished." } } }] : []),
    "hang",
  ]);
  const prompt = request(source,"POST","kuvo/agents/api/session/"+id+"/prompt",{id:"msg_observe",text},agentHeaders);
  await until(() => here.agents.inputs().some(input => input.includes(text)), log, 15000);
  let hold;
  const steers = ["Use the red cover", "Keep the green back"];
  const startTool = async () => {
    here.agents.go("first-words");
    assert.equal((await prompt).status,200);
    await until(async () => (await here.agents.rows(source,id)).some(row =>
      row.content?.some(block => block.type === "tool" && block.state?.status === "running")), log, 15000);
  };
  if (mode === "steer") {
    await startTool();
    for (const [i, words] of steers.entries()) {
      const sent = await request(source,"POST","kuvo/sessions/"+id+"/send",
        {id:"msg_cover"+i,words,delivery:"steer"}, agentHeaders);
      assert.equal(sent.status,200,sent.text);
    }
    assert.deepEqual(savedLine(here.home,id).map(m => [m.text,m.delivery]), steers.map(text => [text,"steer"]));
  }
  if (mode === "early") {
    // The source writes the wake holds after saving stepUntil, before
    // it waits for the running turn. Keep it at exactly that write.
    setWakes(here.home,id,{hold:null});
    hold = new DatabaseSync(path.join(here.home,"wakes/wakes.db"),{timeout:5000});
    t.after(() => hold.close());
    hold.exec("BEGIN IMMEDIATE");
  }
  const start = await request(source,"POST","kuvo/moves",{kind:"chat",id,to:member.key,project:true,receipt:true});
  assert.equal(start.status,202,start.text);
  const journal = path.join(here.home, "run/moves", start.json.move.id+".json");
  // The move reserves the turn before copying. Only the pause starts its deadline.
  await until(() => readJSON(journal).stepUntil, log, 15000);
  assert.equal(readJSON(journal).turns[id], "msg_observe");
  if (mode !== "steer") await startTool();
  assert.equal(here.agents.sent("session/cancel").length,0);
  here.agents.go("finish-step");
  if (hold) {
    // A later update proves the runtime has processed the completion.
    await until(async () => JSON.stringify(await here.agents.rows(source,id)).includes("Build finished."),log,4000);
    assert.equal(here.agents.sent("session/cancel").length,0);
    hold.exec("ROLLBACK");
  }
  await moveRetired(here,start.json.move.id,log);
  const receipt = await request(source,"GET","kuvo/moves/receipt?id="+start.json.move.id);
  assert.equal(receipt.json.state,"done",receipt.text);
  const cuts = (await there.agents.rows(target,id)).map(row => row.metadata?.kuvo?.moveCut).filter(Boolean);
  assert.deepEqual(cuts,[{turn:"msg_observe",at:"step"}]);
  await until(() => there.agents.inputs().some(input => input.includes("Continue the work")),log,15000);
  assert.equal(there.agents.inputs().filter(input => input.includes("Continue the work")).length,1);
  if (mode === "steer") {
    await until(() => there.agents.inputs().length >= 3, () => JSON.stringify(there.agents.inputs()) + log(),15000);
    const order = place => place.agents.inputs().flatMap(input => ["Continue the work",...steers].filter(words => input.includes(words)));
    assert.deepEqual(order(here),[]);
    assert.deepEqual(order(there),["Continue the work",...steers]);
  }
});

test("one project move owns the whole family after restarts and Cancel in every phase", {timeout: 480000}, async t => {
  for (const phase of ["copying", "step", "sending", "starting", "done"]) {
    const committed = phase === "starting" || phase === "done";
    for (const cancel of committed ? [true] : [true, false]) {
      await t.test(phase + (cancel ? " with Cancel" : " resumed"), async t => {
        const {computer, relay} = await agentBench(t);
        const here = await computer("family-home"), there = await computer("family-away");
        const {member} = seedPeerSetup(here.home, relay.url);
        seedPeerSetup(there.home, relay.url, 2);
        here.env.KUVO_TEST_HOLD_TRIP = phase;
        const id = "ses_family", other = "ses_member", side = "ses_side", child = "ses_child";
        const directory = path.join(here.env.HOME, "site");
        write(path.join(directory, "page"), "the only page");
        const secret = randomBytes(48).toString("hex");
        write(path.join(directory, ".env"), secret);
        for (const session of [id, other]) here.agents.seed(session, {directory});
        here.agents.seed(side, {directory, metadata: {kuvo: {sideOf:other}}});
        here.agents.seed(child, {directory, parent:side});
        const waiting = {id:"msg_keep", text:"A message for the side chat"};
        saveQueue(here.home,side,{paused:true,held:[],userPaused:true,waiting:[waiting]});
        let from = here.start(), to = there.start(), [source] = await Promise.all([from.ready(), to.ready()]);
        const logs = () => from.log()+"\n"+to.log();
        await readyToMove(source,id,member);
        setWakes(here.home,other,{hold:"paused",wakes:{ "4102444800-tomorrow": "Keep this wake" }});
        const places = await request(source,"GET","kuvo/moves/places?kind=chat&id="+id);
        const start = await request(source,"POST","kuvo/moves",{
          kind:"chat",id,to:member.key,with:[other],project:true,receipt:true,
          env:true,envFiles:places.json.project.env.files,envIdentity:places.json.project.env.identity,
        });
        assert.equal(start.status,202,start.text);
        const move = start.json.move.id;
        const journal = place => path.join(place.home,"run/moves",move+".json");
        const record = place => fs.existsSync(journal(place)) && readJSON(journal(place));
        const status = () => request(source,"GET","kuvo/moves/receipt?id="+move);
        if (phase === "done") await moveRetired(here,move,logs);
        else await until(async () => {
          const reply = await status();
          assert.notEqual(reply.json.state,"failed",reply.text);
          assert.notEqual(reply.json.state,"done",reply.text);
          if (reply.json.move?.phase !== phase) return false;
          if (phase === "copying") return fs.existsSync(path.join(there.home,"run/trips",move+".json"));
          if (phase === "step") return record(here).turns;
          return record(there).setUpAt;
        },logs,25000);
        if (phase !== "done") assert.deepEqual(record(here).sessions,[id,other,side,child]);
        const privateCopy = path.join(there.home,"run/trips",move,"work");
        const staged = path.join(there.home,"run/moves",move);
        if (phase === "sending" || phase === "starting") {
          assert.ok(fs.readFileSync(path.join(staged,"received-carry/trip-settings/.env"),"utf8") === secret);
          assert.ok(!fs.existsSync(path.join(privateCopy,".env")));
        }
        // Both stop at the durable boundary. Bring them up in either order, with no
        // shared in-memory owner, timers, queued requests or acknowledgements.
        await from.stop();
        await to.stop();
        if (!cancel) delete here.env.KUVO_TEST_HOLD_TRIP;
        if (cancel) {
          from = here.start();
          source = await from.ready();
          const answer = await request(source,"POST","kuvo/moves/"+move+"/cancel",{});
          assert.equal(answer.status,committed ? 409 : 200,answer.text);
          if (phase === "starting") {
            await from.stop();
            delete here.env.KUVO_TEST_HOLD_TRIP;
            from = here.start();
            source = await from.ready();
          }
          to = there.start();
          await to.ready();
        } else {
          to = there.start();
          await to.ready();
          from = here.start();
          source = await from.ready();
        }
        await moveRetired(here,move,logs,75000);
        const gaveUp = cancel && !committed;
        const owner = gaveUp ? here : there, empty = gaveUp ? there : here;
        const receipt = await status();
        assert.equal(receipt.json.state,gaveUp ? "failed" : "done", receipt.text + logs());
        assert.equal(readJSON(path.join(there.home,"run/moves/decisions",move+".json")).as,gaveUp ? "dropped" : "switched");
        assert.ok(!record(there));
        for (const session of [id,other,side,child]) {
          assert.ok(hasAgentSession(owner,session),session);
          assert.ok(!hasAgentSession(empty,session),session);
          const location = readJSON(path.join(agentFolder(owner),session,"session.json")).location.directory;
          assert.equal(fs.readFileSync(path.join(location,"page"),"utf8"),"the only page");
        }
        assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),"the only page");
        assert.equal(fs.existsSync(privateCopy),!gaveUp);
        assert.ok(!fs.existsSync(staged));
        assert.ok(fs.readFileSync(path.join(directory,".env"),"utf8") === secret);
        if (!gaveUp) assert.ok(fs.readFileSync(path.join(privateCopy,".env"),"utf8") === secret);
        assert.deepEqual(savedQueue(owner.home,side).waiting.map(w=>w.message.id),[waiting.id]);
        assert.ok(!savedQueue(empty.home,side)?.waiting?.length);
        assert.equal(wakesOf(owner.home,other).hold,"paused");
        assert.equal(wakesOf(owner.home,other).wakes[0].note,"Keep this wake");
        assert.ok(!wakesOf(empty.home,other).there);
      });
    }
  }
});

test("an accepted answer still waiting in the agent line keeps a project at home", {timeout: 60000}, async t => {
  const {computer, relay} = await agentBench(t);
  const here = await computer("answer-home"), there = await computer("answer-away");
  const {member} = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  here.env.KUVO_TEST_SHORT_MOVE_STEP = "1";
  const id = "ses_answer", directory = path.join(here.env.HOME, "site");
  write(path.join(directory,"page"),"pending");
  here.agents.seed(id,{directory});
  const from = here.start(), to = there.start(), logs = () => from.log() + to.log();
  const [source] = await Promise.all([from.ready(),to.ready()]);
  await readyToMove(source,id,member);
  await here.agents.holdTurn(id);
  const answer = {id:"msg_keepAnswer", text:"SQLite", cardAnswer:"submitted"};
  saveLine(here.home,id,[answer]);
  const start = await request(source,"POST","kuvo/moves",{kind:"chat",id,to:member.key,project:true,receipt:true});
  assert.equal(start.status,202,start.text);
  await until(async () => {
    const result = await request(source,"GET","kuvo/moves/receipt?id="+start.json.move.id);
    assert.notEqual(result.json.state,"done",result.text);
    if (result.json.state !== "failed") return false;
    assert.match(result.json.message,/answer is still on its way/);
    return true;
  },logs,15000);
  assert.equal(here.agents.sent("session/cancel").length,0);
  assert.deepEqual(savedLine(here.home,id).map(({id,text,cardAnswer})=>({id,text,cardAnswer})),[answer]);
  assert.ok(hasAgentSession(here,id) && !hasAgentSession(there,id));
});

for (const cancel of [false, true]) test("a project tells only the side chat the full command it stopped " +
  (cancel ? "at home on Cancel" : "after switching"), {timeout: 90000}, async t => {
  const {computer,relay} = await agentBench(t);
  const configure = folder => {
    const root = path.join(folder,"account");
    return {PATH:standInCodex(root), CODEX_HOME:path.join(root,".codex"), KUVO_CODEX_ROOT:root};
  };
  const here = await computer("commands-home",boxBinary(),configure), there = await computer("commands-away",boxBinary(),configure);
  const {member} = seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  if (cancel) here.env.KUVO_TEST_HOLD_TRIP = "sending";
  const id = "ses_parent", side = "ses_sideCommand", directory = path.join(here.env.HOME,"site");
  write(path.join(directory,"page"),"first");
  here.agents.seed(id,{directory});
  seedCodexSession(here.home,side,{directory,metadata:{kuvo:{sideOf:id}}});
  const command = "npm run watch -- " + "long-argument-".repeat(16) + "end";
  const text = "Watch the files";
  write(path.join(here.env.KUVO_CODEX_ROOT,"codex-script.json"),JSON.stringify({[text]:[
    ["item/started",{item:{type:"commandExecution",id:"watch",command}}],
    {terminals:[{processId:"p-watch",itemId:"watch",command}]},
  ]}));
  const from = here.start(), to = there.start(), logs = () => from.log()+to.log();
  const [source] = await Promise.all([from.ready(),to.ready()]);
  await readyToMove(source,id,member);
  const prompt = await request(source,"POST","kuvo/agents/api/session/"+side+"/prompt",{id:"msg_watch",text},agentHeaders);
  assert.equal(prompt.status,200,prompt.text);
  await until(async () => (await here.agents.rows(source,side)).some(row=>row.type==="idle"), logs,15000);
  await until(async () => {
    const preview = (await request(source,"GET","kuvo/moves/places?kind=chat&id="+id)).json.project;
    return preview.stops.some(job => job.session === side && job.command.length < command.length);
  },logs,15000);
  const start = await request(source,"POST","kuvo/moves",{kind:"chat",id,to:member.key,project:true,receipt:true});
  assert.equal(start.status,202,start.text);
  const move = start.json.move.id;
  if (cancel) {
    const journal = path.join(there.home,"run/moves",move+".json");
    await until(() => fs.existsSync(journal) && readJSON(journal).setUpAt, logs,25000);
    const answer = await request(source,"POST","kuvo/moves/"+move+"/cancel",{});
    assert.equal(answer.status,200,answer.text);
  }
  await moveRetired(here,move,logs,30000);
  const status = await request(source,"GET","kuvo/moves/receipt?id="+move);
  assert.equal(status.json.state,cancel ? "failed" : "done",status.text+logs());
  const moved = session => {
    const file = path.join(agentFolder(cancel ? here : there),session,"agent.json");
    return fs.existsSync(file) ? readJSON(file).kuvoInstructions?.["kuvo.moved"] ?? "" : "";
  };
  assert.ok(moved(side).includes(command));
  assert.ok(!moved(id).includes("npm run watch"));
});

test("all three sidebars keep both project sessions on a round trip", { timeout: 110000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const boxes = await Promise.all(["Studio", "Lab", "Spare"].map(name => computer(name)));
  const [{ main, member }] = boxes.map((box, i) => seedPeerSetup(box.home, relay.url, i + 1, 3));
  const [a, b] = boxes;
  const directory = path.join(a.env.HOME, "website");
  const travel = "ses_travel", stay = "ses_home";
  write(path.join(directory, "page"), "Website");
  write(path.join(a.home, "box/projects.json"), JSON.stringify({
    version: 1, projects: [{ directory, name: "Website", id: "prj_web" }]
  }));
  for (const id of [travel, stay]) a.agents.seed(id, { directory, title: id });
  const records = await Promise.all(boxes.map(box => box.start().ready()));
  const sidebars = await Promise.all(records.map(async (record, i) => {
    const key = i ? main.key + ":" + directory : directory;
    const line = await openLine(record, "?changes=rows&started=under&bots=apart",
      "kuvo/setup/sessions/list/events", { "x-kuvo-from": "app" }, 100000);
    t.after(() => line.close());
    const pages = line.frames(), rows = {};
    return async owner => {
      for (;;) {
        const { value, done } = await pages.next();
        assert.equal(done, false);
        if (value.full) for (const id of Object.keys(rows)) delete rows[id];
        for (const id of value.gone ?? []) delete rows[id];
        Object.assign(rows, value.sessions);
        const page = value.projects?.[key];
        if (!page || !rows[stay] || rows[travel]?.computer?.id !== owner || rows[travel].away) continue;
        const copies = [...Object.values(value.projects), value.chats]
          .flatMap(list => list?.shown ?? []).filter(id => id === travel).length;
        const projects = Object.fromEntries(Object.entries(value.projects).map(([id, project]) => [id, project.name]));
        return { projects, project: rows[travel].project === key, shown: [...page.shown].sort(), total: page.total, copies };
      }
    };
  }));
  const read = owner => Promise.all(sidebars.map(see => see(owner)));
  const initial = await read(main.key);
  await tripLeg(a, records[0], travel, member);
  const visiting = await read(member.key);
  await tripLeg(b, records[1], travel, main, true);
  const returned = await read(main.key);
  for (const [phase, pages] of Object.entries({ initial, visiting, returned })) t.diagnostic(phase + " " + JSON.stringify(pages));
  const both = sidebars.map((_, i) => ({
    projects: { [i ? main.key + ":" + directory : directory]: "Website" },
    project: true, shown: [stay, travel], total: 2, copies: 1
  }));
  assert.deepEqual(initial, both);
  assert.deepEqual(visiting, both);
  assert.deepEqual(returned, both);
});

// The original folder is never supplied by the returning computer.
async function tripLeg(sender, source, id, peer, home = false) {
  await readyToMove(source, id, peer);
  const places = await request(source, "GET", "kuvo/moves/places?kind=chat&id=" + id);
  assert.equal(places.json.places.find(p => p.key === peer.key)?.home === true, home);
  const start = await request(source, "POST", "kuvo/moves", {
    kind:"chat", id, to:peer.key, project:true, receipt:true
  });
  assert.equal(start.status, 202, start.text);
  const move = start.json.move;
  assert.equal(move.going, home ? "home" : "away");
  const done = await until(async () => {
    const r = await request(source, "GET", "kuvo/moves/receipt?id=" + move.id);
    assert.notEqual(r.json?.state, "failed", r.text);
    return r.json?.state === "done" && r.json;
  }, "The conversation never switched", 40000);
  await moveRetired(sender, move.id, () => "The source still has the conversation");
  return done.move.trip;
}

async function openTrip(resident, id, field) {
  let last;
  return until(async () => {
    const page = await request(resident, "GET", "kuvo/sessions/" + id + "/open?takes=1");
    last = page.text;
    return page.status === 200 && (field === "home" ? page.json.project?.home : page.json.landing);
  }, () => "Missing " + field + " on the opened conversation " + last, 15000);
}
function atTrip(place,id) {
  return readJSON(path.join(agentFolder(place), id, "session.json")).location.directory;
}

async function gitVisit(t, ignored = true, homeBox, awayBox, interrupt = false, second = false) {
  const { computer, relay } = await conformanceBench(t, { agents: true, presenceEvents: true });
  const here = await computer("trip-home", homeBox), there = await computer("trip-away", awayBox);
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const id = "ses_gitFiles", directory = path.join(here.env.HOME, "website");
  const git = (cwd, ...args) => {
    const result = spawnSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", ...args],
      { cwd, env: { ...here.env, GIT_CONFIG_NOSYSTEM: "1" }, encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout.trim();
  };
  write(path.join(directory, ".gitignore"), "node_modules/\nbuild/generated/\nprivate notes/\n*.local\n");
  write(path.join(directory, "build/tracked"), "before");
  git(directory, "init", "-q", "-b", "main");
  git(directory, "add", ".");
  git(directory, "commit", "-qm", "before");
  here.agents.seed(id, { directory });
  if (second) here.agents.seed("ses_nextVisit", { directory });
  if (interrupt) here.env.KUVO_TEST_HOLD_TRIP = interrupt === "activation" ? interrupt : "landed:" + id;
  const from = here.start(), to = there.start();
  const [source, target] = await Promise.all([from.ready(), to.ready()]);
  const trip = await tripLeg(here, source, id, member);
  const copy = atTrip(there, id);
  if (ignored) {
    write(path.join(copy, "node_modules/lib/index.js"), "installed");
    write(path.join(copy, "build/generated/main.js"), "compiled");
    write(path.join(copy, "private notes/draft.txt"), "only here");
  }
  return { id, main, member, here, there, source, target, trip, copy, directory, git, to, from, relay };
}

test("a visit preserves the staged version past both expiry dates", {timeout:120000}, async t => {
  const {id, main, here, there, target, source, trip, copy, directory, git, from, to} =
    await gitVisit(t, false);
  write(path.join(copy, "build/tracked"), "staged away");
  git(copy, "add", "build/tracked");
  write(path.join(copy, "build/tracked"), "later away");
  write(path.join(directory, "mine"), "staged here");
  git(directory, "add", "mine");
  await tripLeg(there, target, id, main, true);
  const card = await openTrip(source, id, "landing");
  assert.equal(card.state, "landed");
  assert.equal(git(directory, "show", ":mine"), "staged here");
  assert.equal(fs.readFileSync(path.join(directory, "build/tracked"), "utf8"), "later away");
  const at = path.join(here.home, "run/trips", card.id);
  const saved = path.join(here.home, "box/kept-files", card.id, "staged");
  const draft = path.join("build", "tracked");
  assert.equal(fs.readFileSync(path.join(saved, draft), "utf8"), "staged away");
  assert.ok(card.words.includes(saved), card.words);
  const retired = await ageRetiredTrip(there, to, trip);
  await from.stop();
  const old = Math.floor(Date.now() / 1000) - 8 * 86400;
  for (const file of [at + ".json", path.join(at, "landing/state.json")]) {
    const row = readJSON(file);
    write(file, JSON.stringify({...row, [file.endsWith("state.json") ? "at" : "created"]:old}));
  }
  await here.start().ready();
  await until(() => !fs.existsSync(at), "The landing did not expire");
  assert.ok(!fs.existsSync(retired), "The retired checkout did not expire");
  assert.equal(fs.readFileSync(path.join(saved, draft), "utf8"), "staged away");
});

test("a visit keeps its notice after another session returns to the same project", {timeout:120000}, async t => {
  const {id, main, member, here, there, source, target, trip, copy, directory, git, to} =
    await gitVisit(t, false, undefined, undefined, false, true);
  git(directory, "branch", "kuvo/visit");
  git(copy, "branch", "side", git(copy, "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Only there"));
  await tripLeg(there, target, id, main, true);
  const first = await openTrip(source, id, "landing");
  assert.ok(first.words.includes(trip + "/work"));
  const next = "ses_nextVisit";
  await tripLeg(here, source, next, member);
  await tripLeg(there, target, next, main, true);
  const second = await openTrip(source, next, "landing");
  assert.equal(second.state, "landed");
  const previous = await request(source, "GET", "kuvo/sessions/" + id + "/open?takes=1");
  assert.ok(previous.json.landing?.words.includes(trip + "/work"), "The first session lost its notice");
  assert.deepEqual(previous.json.landing.actions, []);
  await to.stop();
  git(copy, "update-ref", "refs/remotes/test/side", git(copy, "rev-parse", "side"));
  await there.start().ready();
  await until(() => !fs.existsSync(copy), "The older visit never retired", 30000);
  await until(async () => !(await request(source, "GET", "kuvo/sessions/" + id + "/open?takes=1")).json.landing,
    "The old address stayed after retirement");
  assert.equal((await openTrip(source, next, "landing")).actions[0].id, "undo");
});

const visitWire = {timeout:120000, skip:!wireFixture && "Provide the stored release peer mail fixture"};
test("a visit with a missing commit reply lets another move finish", visitWire, async t => {
  const {id, main, member, here, there, source, target, trip, copy, git, relay, to} =
    await gitVisit(t, false, undefined, undefined, false, true);
  const replies = mailBetween(relay, await testMail(t), here, there);
  let held = false;
  const release = relay.intercept(Buffer.from(main.address, "base64url"), Buffer.from(member.address, "base64url"), packet => {
    if (!replies.read(packet)?.projectLink?.answer?.confirmed) return false;
    held = true;
    return true;
  });
  t.after(release);
  git(copy, "branch", "side", git(copy, "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Only there"));
  await readyToMove(target, id, main);
  const start = await request(target, "POST", "kuvo/moves", {kind:"chat", id, to:main.key, project:true, receipt:true});
  assert.equal(start.status, 202, start.text);
  await until(() => held, "No commit reply to hold", 30000);
  await moveRetired(there, start.json.move.id, () => "The driver waited for the commit reply", 5000);
  await tripLeg(here, source, "ses_nextVisit", member);
  assert.ok(fs.existsSync(copy));
  // Lose that reply entirely. Restart must verify the existing home ref.
  await to.stop();
  release();
  await there.start().ready();
  await until(() => !fs.existsSync(copy), "The missing receipt was never recovered", 30000);
  assert.ok(fs.existsSync(path.join(there.home, "run/trips", trip, "commits.json")));
});

test("a visit with a collision does not send the same offer on reconnect", visitWire, async t => {
  const {id, main, member, here, there, source, target, copy, directory, git, relay, to, trip} =
    await gitVisit(t, false, undefined, undefined, false, true);
  const sent = mailBetween(relay, await testMail(t), there, here);
  const offers = () => sent.sent().filter(m => m.projectLink?.ask?.tripCommits).length;
  const side = git(copy, "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Only there");
  git(copy, "branch", "side", side);
  git(directory, "branch", "kuvo/visit");
  await tripLeg(there, target, id, main, true);
  await until(() => offers() === 1, "The first offer is missing");
  await until(() => fs.existsSync(path.join(there.home, "run/trips", trip, "commits-retry")), "Missing refusal");
  await to.stop();
  await until(async () => (await request(source, "GET", "kuvo/computers")).json.computers
    .some(row => row.key === member.key && row.reach === "away"), "Home never saw the visit disconnect");
  await there.start().ready();
  await tripLeg(here, source, "ses_nextVisit", member);
  assert.equal(offers(), 1);
  assert.ok((await openTrip(source, id, "landing")).words.includes(trip + "/work"));
});

test("a visit interrupted after landing replays the return before retiring", { timeout: 120000 }, async t => {
  const { id, main, here, there, target, trip, copy, directory, git, to, from } =
    await gitVisit(t, false, undefined, undefined, true);
  git(copy, "checkout", "-qb", "extra");
  git(copy, "commit", "--allow-empty", "-qm", "Before the crash");
  const commit = git(copy, "rev-parse", "HEAD");
  git(copy, "checkout", "-q", "main");
  await readyToMove(target, id, main);
  const back = await request(target, "POST", "kuvo/moves",
    { kind: "chat", id, to: main.key, project: true, receipt: true });
  assert.equal(back.status, 202, back.text);
  const move = back.json.move.id;
  const accepted = path.join(here.home, "run/trips", trip, "accepted-" + move + ".json");
  await until(() => fs.existsSync(accepted), "The files didn't land", 30000);
  await from.stop();
  await to.stop();
  assert.equal(git(copy, "rev-parse", "extra"), commit);
  assert.ok(!fs.existsSync(path.join(there.home, "run/trips", trip, "retired")));
  delete here.env.KUVO_TEST_HOLD_TRIP;
  const updated = there.start(), restarted = here.start();
  await Promise.all([updated.ready(), restarted.ready()]);
  await moveRetired(there, move, () => updated.log() + restarted.log(), 40000);
  await until(() => !fs.existsSync(copy), "The restarted visit did not retire", 30000);
  assert.equal(git(directory, "for-each-ref", "--format=%(objectname)", "refs/heads/kuvo/visit"), commit);
  assert.ok(!fs.existsSync(await ageRetiredTrip(there, updated, trip)));
});

test("a visit interrupted before landing sends the commits after Try Again", { timeout: 120000 }, async t => {
  const { id, main, here, there, target, trip, copy, directory, git, to, from } =
    await gitVisit(t, false, undefined, undefined, "activation");
  const commit = git(copy, "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Still here");
  git(copy, "branch", "side", commit);
  await readyToMove(target, id, main);
  const back = await request(target, "POST", "kuvo/moves",
    { kind: "chat", id, to: main.key, project: true, receipt: true });
  assert.equal(back.status, 202, back.text);
  const move = back.json.move.id;
  const journal = path.join(here.home, "run/moves", move + ".json");
  await until(() => fs.existsSync(journal) && readJSON(journal).activation, () => from.log(), 30000);
  await from.stop();
  delete here.env.KUVO_TEST_HOLD_TRIP;
  fs.renameSync(directory, directory + "-away");
  const restarted = here.start(), home = await restarted.ready();
  await moveRetired(there, move, () => to.log() + restarted.log(), 40000);
  assert.equal((await openTrip(home, id, "landing")).state, "waits");
  assert.equal(git(copy, "rev-parse", "side"), commit);
  fs.renameSync(directory + "-away", directory);
  const retry = await request(home, "POST", "kuvo/landings/" + move + "/action", { action: "retry" });
  assert.equal(retry.status, 200, retry.text);
  await until(() => !fs.existsSync(copy), "Late acceptance never reached the visitor", 20000);
  assert.equal(git(directory, "for-each-ref", "--format=%(objectname)", "refs/heads/kuvo/visit"), commit);
  assert.ok(!fs.existsSync(await ageRetiredTrip(there, to, trip)));
});

const released080 = namedBeta("KUVO_CONFORMANCE_080_BOX_BIN");
test("a visit with 0.8.0 at home waits for proof of the staged version alone",
  { timeout: 120000, skip: released080.skip }, async t => {
    const {id, main, here, there, target, source, trip, copy, directory, git, from, to} =
      await gitVisit(t, false, await released080.load());
    write(path.join(copy, "build/tracked"), "first draft");
    git(copy, "add", "build/tracked");
    write(path.join(copy, "build/tracked"), "working draft");
    write(path.join(directory, "mine"), "staged here");
    git(directory, "add", "mine");
    await tripLeg(there, target, id, main, true);
    const card = await openTrip(source, id, "landing");
    const name = path.join("staged", "build", "tracked");
    assert.equal(fs.readFileSync(path.join(here.home, "run/trips", card.id, "landing", name), "utf8"), "first draft");
    assert.equal(git(copy, "show", ":build/tracked"), "first draft");
    await from.stop();
    await until(async () => (await request(target, "GET", "kuvo/computers")).json.computers
      .some(row => row.key === main.key && row.reach === "away"), "Visitor never saw home disconnect");
    await here.start(boxBinary()).ready();
    await until(() => !fs.existsSync(copy), "An upgraded home never confirmed the staged file", 30000);
    assert.ok(!fs.existsSync(await ageRetiredTrip(there, to, trip)));
    assert.equal(fs.readFileSync(path.join(here.home, "box/kept-files", card.id, name), "utf8"), "first draft");
  });

for (const old of ["home", "visitor"]) {
  test("a visit with 0.8.0 at " + old + " keeps the branch until both update",
    { timeout: 150000, skip: released080.skip }, async t => {
      const prior = await released080.load();
      const { id, main, there, here, target, trip, copy, directory, git, to, from, relay } =
        await gitVisit(t, false, old === "home" ? prior : undefined, old === "visitor" ? prior : undefined);
      const sent = wireFixture && mailBetween(relay, await testMail(t), there, here);
      git(directory, "commit", "--allow-empty", "-qm", "Meanwhile");
      const own = git(directory, "rev-parse", "HEAD");
      git(copy, "commit", "--allow-empty", "-qm", "Also on main");
      const divergent = git(copy, "rev-parse", "HEAD");
      git(copy, "checkout", "-qb", "side", "HEAD^");
      git(copy, "commit", "--allow-empty", "-qm", "Unpublished");
      const commit = git(copy, "rev-parse", "HEAD");
      git(copy, "checkout", "-q", "main");
      await tripLeg(there, target, id, main, true);
      if (sent) assert.equal(sent.sent().filter(m => {
        const ask = m.projectLink?.ask;
        return ask?.tripCommits || ask?.visit || ask?.earlierVisits;
      }).length, 0);
      assert.equal(git(copy, "rev-parse", "side"), commit);
      assert.equal(git(directory, "rev-parse", "HEAD"), own);
      const saved = () => git(directory, "for-each-ref", "--format=%(objectname)", "refs/heads/kuvo/visit");
      if (old === "visitor") assert.equal(saved(), divergent);
      else assert.equal(git(copy, "rev-parse", "main"), divergent);
      let updated = to;
      if (old === "home") {
        await from.stop();
        await until(async () => (await request(target, "GET", "kuvo/computers")).json.computers
          .some(row => row.key === main.key && row.reach === "away"), "Visitor never saw home disconnect");
        await here.start(boxBinary()).ready();
      } else {
        await to.stop();
        const visit = path.join(there.home, "run/trips", trip);
        let holder;
        if (process.platform !== "win32" && fs.existsSync("/usr/bin/python3")) {
          holder = spawn("/usr/bin/python3", ["-I", "-c",
            "import fcntl,sys; f=open(sys.argv[1],'a'); fcntl.flock(f,fcntl.LOCK_EX); print('held',flush=True); sys.stdin.read()",
            path.join(visit, ".transfer")], {env:there.env, cwd:there.env.HOME});
          t.after(() => holder.stdin.end());
          await once(holder.stdout, "data");
        }
        updated = there.start(boxBinary());
        await updated.ready();
        if (holder) {
          await until(() => fs.existsSync(path.join(visit, "commits.json")), "The busy checkout lost its retry", 30000);
          assert.ok(fs.existsSync(copy));
          holder.stdin.end();
          await once(holder, "exit");
        }
      }
      await until(() => !fs.existsSync(copy), "Previously kept visit didn't retire", 30000);
      assert.deepEqual(saved().split("\n").sort(), [commit, divergent].sort());
      assert.equal(git(directory, "rev-parse", "HEAD"), own);
      assert.ok(!fs.existsSync(await ageRetiredTrip(there, updated, trip)));
    });
}

test("a visit protects the exact commit when both computers commit on main", { timeout: 90000 }, async t => {
  const { id, main, source, target, there, copy, directory, git, trip, to } = await gitVisit(t, false);
  write(path.join(copy, "build/tracked"), "away");
  git(copy, "commit", "-qam", "Away");
  const away = git(copy, "rev-parse", "HEAD");
  git(directory, "commit", "--allow-empty", "-qm", "Meanwhile");
  const here = git(directory, "rev-parse", "HEAD");
  await tripLeg(there, target, id, main, true);
  assert.equal((await openTrip(source, id, "landing")).state, "landed");
  assert.equal(git(directory, "rev-parse", "HEAD"), here);
  await until(() => !fs.existsSync(copy), "The divergent commit was never confirmed", 30000);
  assert.equal(git(directory, "for-each-ref", "--format=%(objectname)", "refs/heads/kuvo/visit"), away);
  assert.equal(fs.readFileSync(path.join(directory, "build/tracked"), "utf8"), "away");
  assert.ok(!fs.existsSync(await ageRetiredTrip(there, to, trip)));
});

test("a visit brings home every commit without changing home refs", { timeout: 150000 }, async t => {
  const { id, main, there, source, target, trip, copy, directory, git, to } = await gitVisit(t, false);
  git(directory, "commit", "--allow-empty", "-qm", "Meanwhile");
  git(directory, "branch", "side");
  git(directory, "tag", "saved");
  write(path.join(directory, "build/tracked"), "home stash");
  git(directory, "stash", "push");
  const own = () => ["HEAD", "side", "saved", "refs/stash"].map(ref => git(directory, "rev-parse", ref));
  const before = own();
  const commits = [];
  const save = name => {
    git(copy, "commit", "--allow-empty", "-qm", name);
    commits.push(git(copy, "rev-parse", "HEAD"));
  };
  save("Only on main");
  git(copy, "checkout", "-qb", "side", "HEAD^");
  save("On side");
  git(copy, "checkout", "-q", "--detach", "main^");
  save("Tagged");
  git(copy, "tag", "-a", "saved", "-m", "Saved");
  git(copy, "checkout", "-q", "--detach", "main^");
  save("Detached");
  for (const draft of ["older", "newer"]) {
    write(path.join(copy, "build/tracked"), draft);
    git(copy, "stash", "push");
    commits.push(git(copy, "rev-parse", "refs/stash"));
  }
  await tripLeg(there, target, id, main, true);
  await until(() => !fs.existsSync(copy), "The extra histories were never confirmed", 30000);
  const landing = await openTrip(source, id, "landing");
  assert.equal(landing.state, "landed");
  assert.deepEqual(own(), before);
  const returned = git(directory, "for-each-ref", "--format=%(objectname)", "refs/heads/kuvo/visit");
  assert.deepEqual(returned.split("\n").sort(), commits.sort());
  assert.ok(!landing.words.includes(trip + "/work"), landing.words);
  const retired = await ageRetiredTrip(there, to, trip);
  assert.ok(!fs.existsSync(retired), "The returned copy stayed in the trash");
});

test("a visit tells where commits remain if Git cannot create a branch", { timeout: 90000 }, async t => {
  const { id, main, there, source, target, copy, directory, git, trip, to } = await gitVisit(t, false);
  git(directory, "branch", "kuvo/visit");
  const occupied = git(directory, "rev-parse", "kuvo/visit");
  git(copy, "checkout", "-qb", "side");
  git(copy, "commit", "--allow-empty", "-qm", "Keep");
  const commit = git(copy, "rev-parse", "HEAD");
  git(copy, "checkout", "-q", "main");
  await tripLeg(there, target, id, main, true);
  const landing = await openTrip(source, id, "landing");
  assert.equal(landing.state, "landed");
  assert.equal(landing.words.split("\n").at(-1),
    "Some commits stayed on " + landing.from + ", in ~/.kuvo-code/run/trips/" + trip + "/work.");
  assert.equal(git(directory, "rev-parse", "kuvo/visit"), occupied);
  assert.equal(git(copy, "rev-parse", "side"), commit);
  assert.ok(!fs.existsSync(path.join(there.home, "run/trips", trip, "retired")));
  await to.stop();
  git(copy, "update-ref", "refs/remotes/test/side", commit);
  const updated = there.start();
  await updated.ready();
  await until(() => !fs.existsSync(copy), "A remote now has the branch", 30000);
  await until(async () => !(await openTrip(source, id, "landing")).words.includes(trip + "/work"),
    "The card still points to the retired copy");
  assert.ok(!fs.existsSync(await ageRetiredTrip(there, updated, trip)));
});

test("a branch left on a visit survives coming home and visiting again", { timeout: 150000 }, async t => {
  const { id, main, member, here, there, source, target, trip, copy, directory, git, to } = await gitVisit(t);
  git(copy, "checkout", "-qb", "side");
  write(path.join(copy, "build/tracked"), "only on side");
  git(copy, "commit", "-qam", "Away");
  const saved = "kuvo/visit/branch-" + git(copy, "rev-parse", "HEAD").slice(0, 12);
  git(copy, "checkout", "-q", "main");
  await tripLeg(there, target, id, main, true);
  assert.equal((await openTrip(source, id, "landing")).state, "landed");
  assert.equal(atTrip(here, id), directory);
  assert.equal(git(directory, "branch", "--list", "side"), "");
  await until(() => !fs.existsSync(copy), "The confirmed branch never retired", 30000);
  assert.equal(git(directory, "show", saved + ":build/tracked"), "only on side");
  assert.ok(!fs.existsSync(copy));
  await to.stop();
  // Observe the departure so tripLeg waits for the new connection. The
  // restarted computer can serve local requests before it joins the relay.
  await until(async () => (await request(source, "GET", "kuvo/computers")).json.computers
    .some(row => row.key === member.key && row.reach === "away"), "Home never saw the visitor disconnect");
  const record = path.join(there.home, "run/trips", trip + ".json");
  write(record, JSON.stringify({ ...readJSON(record), created: 1 }));
  const restarted = await there.start().ready();
  await tripLeg(here, source, id, member);
  await openTrip(restarted, id, "home");
  const second = atTrip(there, id);
  assert.notEqual(second, copy);
  assert.equal(git(directory, "show", saved + ":build/tracked"), "only on side");
  // The original branch can itself be the one left behind.
  git(second, "commit", "--allow-empty", "-qm", "Only on main");
  git(second, "checkout", "-qb", "other", "HEAD^");
  const route = "kuvo/sessions/" + id, desktop = { "x-kuvo-from": "app" };
  const actions = await request(restarted, "GET", route + "/actions", undefined, desktop);
  assert.doesNotMatch(actions.json.actions.find(a => a.id === "delete").confirm.message, /trash for seven days/);
  const gone = await request(restarted, "DELETE", route, undefined, desktop);
  assert.equal(gone.status, 200, gone.text);
  assert.equal(git(second, "log", "-1", "--format=%s", "main"), "Only on main");
});

test("a Git trip brings home untracked files even in build and dist", { timeout: 90000 }, async t => {
  const { id, main, there, source, target, copy, directory, git, trip } = await gitVisit(t);
  const names = ["build/draft", "dist/src/design", "src/target", "node_modules.txt"];
  for (const file of names) write(path.join(copy, file), file);
  write(path.join(copy, "build/tracked"), "edited");
  git(copy, "commit", "-qam", "On main");
  const untracked = folder => git(folder, "ls-files", "--others", "--exclude-standard").split("\n").sort();
  assert.deepEqual(untracked(copy), names.sort());
  await tripLeg(there, target, id, main, true);
  const landing = await openTrip(source, id, "landing");
  assert.equal(landing.state, "landed", JSON.stringify(landing));
  assert.equal(landing.stays, undefined);
  assert.equal(git(directory, "log", "-1", "--format=%s"), "On main");
  assert.deepEqual(untracked(directory), names);
  for (const file of names) assert.equal(fs.readFileSync(path.join(directory, file), "utf8"), file);
  assert.equal(fs.readFileSync(path.join(directory, "build/tracked"), "utf8"), "edited");
  assert.ok(!fs.existsSync(path.join(directory, "private notes")));
  assert.ok(!fs.existsSync(path.join(directory, "build/generated")));
  assert.ok(!fs.existsSync(path.join(directory, "node_modules")));
  await until(() => !fs.existsSync(copy), "The checkout was never retired", 30000);
  const trash = path.join(there.home, "trash");
  const kept = fs.readdirSync(trash).find(n => n.endsWith("-trip-" + trip));
  assert.equal(fs.readFileSync(path.join(trash, kept, "work/private notes/draft.txt"), "utf8"), "only here");
});

test("a Git trip names new ignored work in the delete warning and leaves generated files quiet", { timeout: 90000 }, async t => {
  const { id, there, target, copy, trip, to } = await gitVisit(t);
  write(path.join(copy, "journal.local"), "only here too");
  const route = "kuvo/sessions/" + id, desktop = { "x-kuvo-from": "app" };
  const actions = await request(target, "GET", route + "/actions", undefined, desktop);
  assert.equal(actions.status, 200, actions.text);
  const { message } = actions.json.actions.find(a => a.id === "delete").confirm;
  assert.match(message, /journal\.local/);
  assert.match(message, /private notes\/draft\.txt/);
  assert.doesNotMatch(message, /node_modules|generated|\d+ more/);
  const gone = await request(target, "DELETE", route, undefined, desktop);
  assert.equal(gone.status, 200, gone.text);
  await until(() => !fs.existsSync(copy), "The copy wasn't retired");
  const retired = await ageRetiredTrip(there, to, trip);
  assert.equal(fs.readFileSync(path.join(retired, "work/journal.local"), "utf8"), "only here too");
});

for (const extra of [null, "private notes/draft.txt", ".git/hooks/pre-commit"]) {
  test(`a returned Git trip expires after a week unless it has local work (extra=${extra})`, { timeout: 90000 }, async t => {
    const { id, main, there, source, target, copy, directory, trip, to, git } = await gitVisit(t, false);
    if (extra) write(path.join(copy, extra), "only here");
    if (!extra) git(copy, "commit-graph", "write", "--reachable");
    write(path.join(copy, "build/tracked"), "returned");
    await tripLeg(there, target, id, main, true);
    assert.equal((await openTrip(source, id, "landing")).state, "landed");
    assert.equal(fs.readFileSync(path.join(directory, "build/tracked"), "utf8"), "returned");
    const retired = await ageRetiredTrip(there, to, trip);
    if (extra) {
      assert.equal(fs.readFileSync(path.join(retired, "work", extra), "utf8"), "only here");
    } else {
      assert.ok(!fs.existsSync(retired), "The returned copy stayed in the trash");
    }
  });
}

async function ageRetiredTrip(there, to, trip) {
  const trash = path.join(there.home, "trash");
  // Age the retired copy past the Undo week. Startup reclaims the comparison data.
  const at = path.join(there.home, "run/trips", trip);
  await until(() => fs.existsSync(path.join(at, "closed")), "Home didn't acknowledge retirement");
  const kept = fs.readdirSync(trash).find(n => n.endsWith("-trip-" + trip));
  assert.ok(kept && fs.existsSync(path.join(trash, kept, "work")));
  await to.stop();
  const old = Math.floor(Date.now() / 1000) - 8 * 86400;
  const aged = old * 1000 + "-trip-" + trip;
  fs.renameSync(path.join(trash, kept), path.join(trash, aged));
  write(at + ".json", JSON.stringify({ ...readJSON(at + ".json"), created: old }));
  write(path.join(at, "retired"), String(old));
  // After an upgrade use the current version for expiry too.
  await there.start(boxBinary()).ready();
  await until(() => !fs.existsSync(at + ".json"), "The retired trip's comparison data stayed");
  return path.join(trash, aged);
}

test("a Git trip refuses an oversized new file in build and keeps the session there", {
  timeout: 90000, skip: process.platform === "win32" && "Needs sparse files without allocating 4 GiB"
}, async t => {
  const { id, main, there, target, copy } = await gitVisit(t);
  const file = path.join(copy, "build/recording");
  write(file, "");
  fs.truncateSync(file, 2 ** 32 + 1);
  await readyToMove(target, id, main);
  const start = await request(target, "POST", "kuvo/moves", { kind: "chat", id, to: main.key, project: true, receipt: true });
  assert.equal(start.status, 202, start.text);
  const end = await until(async () => {
    const r = await request(target, "GET", "kuvo/moves/receipt?id=" + start.json.move.id);
    return ["failed", "done"].includes(r.json?.state) && r.json;
  }, "The move never finished", 40000);
  assert.equal(end.state, "failed", JSON.stringify(end));
  assert.match(end.message, /build\/recording/);
  assert.match(end.message, /4 GiB/);
  assert.equal(atTrip(there, id), copy);
  assert.equal(fs.statSync(file).size, 2 ** 32 + 1);
});

for (const mode of ["plain", "worktree", "main offline", "onward", "conflict", "combine retry", "combine restart", "combine saved interruption", "combine undo after restart", "combine stop", "combine empty", "combine some", "combine link", "combine picture", "delete", "onward Git", "onward Git older branch"]) {
  test("a project comes home with Undo and Put Back in a " + mode, {timeout:165000}, async t=>{
    const {computer,relay}=await agentBench(t);
    const here=await computer("trip-home"),there=await computer("trip-away");
    const third=mode.startsWith("onward") ? await computer("trip-third") : null;
    const offline=mode==="main offline";
    const count=offline || third ? 3 : 2;
    const {main,member,spare}=seedPeerSetup(here.home,relay.url,offline?2:1,count);
    seedPeerSetup(there.home,relay.url,offline?3:2,count);
    if(third) seedPeerSetup(third.home,relay.url,3,3);
    const origin=offline?member:main;
    const id="ses_roundTrip", directory=path.join(here.env.HOME,"website");
    const git=(at,...args)=>{
      const r=spawnSync("git",["-c","user.name=Test","-c","user.email=test@example.invalid",...args],
        {cwd:at,env:{...here.env,GIT_CONFIG_NOSYSTEM:"1"},encoding:"utf8"});
      assert.equal(r.status,0,r.stderr);
      return r.stdout.trim();
    };
    const picture=mode==="combine picture", some=mode==="combine some", stop=mode==="combine stop";
    const two=picture || some || stop || mode==="conflict";
    const tracked=mode==="worktree" || mode.startsWith("onward Git") || picture;
    const text="one\ntwo\nthree\nfour\nfive\n";
    if(tracked){
      const repo=path.join(here.env.HOME,"repository");
      write(path.join(repo,"page"),text);
      git(repo,"init","-q","-b","main");
      git(repo,"add","page");
      git(repo,"commit","-qm","initial");
      git(repo,"worktree","add","-b","overnight",directory);
    }else write(path.join(directory,"page"),text);
    if(two) write(path.join(directory,"logo.png"),Buffer.from([0,1]));
    if(third&&!tracked) write(path.join(directory,"preserved"),"draft before departure");
    here.agents.seed(id,{directory,title:"Overnight work"});
    const from=here.start(),to=there.start(),next=third?.start();
    const [source,target,other]=await Promise.all([from.ready(),to.ready(),next?.ready()]);
    const trip=await tripLeg(here,source,id,offline?spare:member);
    const home=await openTrip(target,id,"home");
    assert.deepEqual(Object.keys(home).sort(),["computer","name","trip"]);
    assert.equal(home.computer,origin.key);
    assert.equal(home.trip,trip);
    assert.ok(Buffer.byteLength(JSON.stringify(home))<200);
    const desktop = {"x-kuvo-from":"app"};
    const row = await until(async () => {
      const list=await request(target,"GET","kuvo/sessions/list",undefined,desktop);
      return list.json?.sessions?.[id]?.home && list.json.sessions[id];
    },"The session never appeared under the home project");
    assert.deepEqual(row.home,home);
    assert.equal(row.kind,"project");
    assert.equal(row.project,directory);
    let copy=atTrip(there,id);
    if(mode==="delete") {
      for (let a=0;a<14;a++) write(path.join(copy,"change-"+String(a).padStart(2,"0")),"new");
      const route="kuvo/sessions/"+id;
      const actions=await request(target,"GET",route+"/actions",undefined,desktop);
      assert.equal(actions.status,200,actions.text);
      const confirm=actions.json.actions.find(a=>a.id==="delete").confirm;
      assert.match(confirm.message,/change-00.*change-01.*and 12 more/);
      const gone=await request(target,"DELETE",route,undefined,desktop);
      assert.equal(gone.status,200,gone.text);
      await until(()=>!fs.existsSync(copy),"The copy wasn't retired");
      const trash=path.join(there.home,"trash");
      const kept=fs.readdirSync(trash).find(n=>n.endsWith("-trip-"+trip));
      assert.equal(fs.readFileSync(path.join(trash,kept,"work/change-13"),"utf8"),"new");
      return;
    }
    if(mode==="plain"){
      fs.symlinkSync("page",path.join(copy,"alias"));
    }
    assert.notEqual(copy,directory);
    write(path.join(copy,"page"),text.replace("one","ONE"));
    if(tracked){
      git(copy,"add","page");
      git(copy,"commit","-qm","away");
      write(path.join(copy,"new"),"staged");
      git(copy,"add","new");
      write(path.join(copy,"new"),"working");
    }
    if(third){
      if(!tracked){
        fs.unlinkSync(path.join(copy,"preserved"));
        fs.symlinkSync("page",path.join(copy,"preserved"));
      }
      if (tracked) {
        const side = git(copy, "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "Left on the first visit");
        git(copy, "branch", "other", side);
      }
      await tripLeg(there,target,id,spare);
      assert.deepEqual(await openTrip(other,id,"home"),home);
      copy=atTrip(third,id);
      assert.equal(fs.readFileSync(path.join(copy,"page"),"utf8"),text.replace("one","ONE"));
      if (mode === "onward Git older branch") {
        const middle = git(copy, "rev-parse", "HEAD");
        git(copy, "checkout", "-qb", "older", "HEAD^");
        await tripLeg(third, other, id, origin, true);
        await until(() => !fs.existsSync(copy), "The earlier branch was not confirmed", 30000);
        assert.equal(git(directory, "rev-parse", "kuvo/visit/branch-" + middle.slice(0,12)), middle);
        assert.equal(git(directory, "log", "-1", "--format=%s"), "initial");
        assert.ok((await openTrip(source, id, "landing")).words.includes(trip + "/work"));
        return;
      }
    }
    assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),text);
    const own=text.replace("five","FIVE");
    if(mode==="conflict" || mode.startsWith("combine ")) {
      const page=path.join(directory,"page");
      write(page,"changed at home");
      write(path.join(copy,"other"),"clean work");
      const logo=path.join(directory,"logo.png");
      if(two) {
        fs.writeFileSync(logo,Buffer.from([0,2]));
        fs.writeFileSync(path.join(copy,"logo.png"),Buffer.from([0,3]));
      }
      const words="Combine the project files";
      const line=two?"Combine 2 files that changed on both computers":"Combine 1 file that changed on both computers";
      const reply={update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Done."}}};
      const steps=[{until:"finish-combine"},{combinePage:true, picture:picture||mode==="conflict"},reply];
      const undo=mode==="combine undo after restart", saved=mode==="combine saved interruption" || undo;
      const restart=mode==="combine restart" || saved, retry=mode==="combine retry", edit=mode==="conflict";
      const empty=mode==="combine empty", link=mode==="combine link";
      let resident=source;
      const prompts=()=>here.agents.prompts().filter(text=>text.includes(words));
      // The route starts a refresh and returns the last complete queue view.
      const previousInput=present=>until(async()=>{
        const queue=await request(resident,"GET","kuvo/sessions/"+id+"/queue?items=1",undefined,desktop);
        assert.equal(queue.status,200,queue.text);
        if(!Array.isArray(queue.json.items)) return false;
        const turn=path.basename(path.dirname(first.result));
        const item=queue.json.items.find(row=>row.id===turn);
        return present ? item : !item;
      },present?"The interrupted combine never appeared in the queue":"The old combine stayed in the queue");
      const folders=()=>{
        const prompt=prompts().at(-1);
        const paths=JSON.parse(prompt.match(/^\{.*"result":.*\}$/gm)?.at(-1)??"null");
        assert.ok(paths,prompt);
        assert.equal(path.basename(paths.result),"result");
        assert.equal(path.dirname(path.dirname(paths.result)),path.join(here.home,"run/trips",active.id,"landing/combine"));
        for(const key of ["before","here","away"]) {
          const input=path.join(paths[key],"page");
          if(process.platform!=="win32") assert.equal(fs.statSync(input).mode&0o222,0);
        }
        assert.equal(fs.readFileSync(path.join(paths.before,"page"),"utf8"),text);
        assert.equal(fs.readFileSync(path.join(paths.away,"page"),"utf8"),text.replace("one","ONE"));
        return paths;
      };
      here.agents.script(words,restart||stop?[{combinePage:true},"hang"]:
        retry?[{error:{code:-32603,message:"Could not combine this page."}}]:
        empty?[reply]:link?[{until:"finish-combine"},reply]:steps);
      await tripLeg(there,target,id,origin,true);
      const state=expected=>{
        let row;
        return until(async()=>{
          row=await openTrip(resident,id,"landing");
          return row.state===expected && row;
        },()=>"Expected "+expected+", saw "+JSON.stringify(row)+"\n"+from.log()+"\n"+to.log(),20000);
      };
      const act=async (landing,action)=>{
        const r=await request(resident,"POST","kuvo/landings/"+landing.id+"/action",{action});
        assert.equal(r.status,200,r.text);
        return r.json.landing;
      };
      let active,first;
      if(!empty&&!retry) {
        active=await state("combining");
        assert.deepEqual(active.actions,[]);
        await until(()=>prompts().length===1,()=>from.log(),15000);
        first=folders();
        assert.equal(fs.readFileSync(path.join(first.here,"page"),"utf8"),"changed at home");
        assert.equal(fs.readFileSync(path.join(directory,"other"),"utf8"),"clean work");
        if(restart||stop){
          await until(()=>fs.existsSync(path.join(first.result,"page")),"No partial result");
          assert.equal(fs.readFileSync(page,"utf8"),"changed at home");
          if(stop){
            const stopped=await request(resident,"POST","kuvo/sessions/"+id+"/stop",{});
            assert.equal(stopped.status,200,stopped.text);
          }else{
            await from.stop();
            if(saved){
              // Shutdown can save the interruption after the inbox has closed.
              // Reproduce that write order with the real outstanding input.
              const file=path.join(here.home,"run/trips",active.id,"landing/state.json");
              const record=readJSON(file);
              assert.equal(record.phase,"Done");
              assert.ok(record.result.Wait || record.result.Combining.turn===path.basename(path.dirname(first.result)));
              record.result={Wait:"Combining stopped. Try again, or use Undo to take out the changes already here."};
              write(file,JSON.stringify(record));
            }
            resident=await here.start().ready();
          }
        }else{
          assert.equal((await act(active,"retry")).state,"combining");
          if(edit) write(page,"another home edit");
          if(link) fs.symlinkSync(path.join(first.away,"page"),path.join(first.result,"page"));
          if(link||some) write(path.join(first.result,"extra"),"not requested");
          here.agents.go("finish-combine");
        }
      }
      if(retry||restart||stop||edit||empty||link){
        const waiting=await state("waits");
        assert.deepEqual(waiting.actions.map(a=>a.id),["retry","undo"]);
        assert.match(waiting.why,/try again/i);
        assert.equal(prompts().length,1);
        if(restart){
          const item=await previousInput(true);
          assert.equal(item.from,"Kuvo");
          assert.equal(item.words,line);
        }
        assert.equal(fs.readFileSync(page,"utf8"),edit?"another home edit":"changed at home");
        assert.equal(fs.readFileSync(path.join(directory,"other"),"utf8"),"clean work");
        assert.ok(!fs.existsSync(path.join(directory,"extra")));
        if(two) assert.deepEqual(fs.readFileSync(logo),Buffer.from([0,2]));
        if(stop||empty||link||undo){
          if(stop) assert.match(waiting.why,/stopped/i);
          const separate=await request(resident,"POST","kuvo/landings/"+waiting.id+"/action",{action:"separateFolder"});
          assert.equal(separate.status,409,separate.text);
          assert.equal((await act(waiting,"undo")).state,"undone");
          if(undo) await previousInput(false);
          assert.ok(!fs.existsSync(path.join(directory,"other")));
          assert.equal(fs.readFileSync(page,"utf8"),"changed at home");
          assert.equal(prompts().length,1);
          return;
        }
        here.agents.script(words,[{until:"retry-combine"},...steps.slice(1)]);
        await act(waiting,"retry");
        active=await state("combining");
        await until(()=>prompts().length===2,()=>"Expected a fresh attempt. "+JSON.stringify(
          readJSON(path.join(here.home,"run/trips",active.id,"landing/state.json")))+from.log(),15000);
        const fresh=folders();
        assert.notEqual(fresh.result,first?.result);
        assert.equal(fs.readFileSync(path.join(fresh.here,"page"),"utf8"),edit?"another home edit":"changed at home");
        if(restart){
          await previousInput(false);
          write(path.join(first.result,"page"),"late answer");
        }
        here.agents.go("retry-combine");
      }
      const result=await state("landed");
      const note=(await agentUsers(here,id)).findLast(row=>row.text?.includes(words));
      assert.equal(note.metadata?.kuvo?.person,false);
      assert.deepEqual(note.metadata.kuvo.note,{from:"Kuvo",line});
      assert.deepEqual(result.combined,picture||edit?["logo.png","page"]:["page"]);
      if(some) {
        assert.match(result.words,/logo\.png.*stayed|1 file stayed/);
        assert.deepEqual(result.left,["logo.png"]);
      }
      assert.ok(!fs.existsSync(path.join(directory,"extra")));
      const original=edit?"another home edit":"changed at home";
      const check=()=>{
        assert.equal(fs.readFileSync(page,"utf8"),original+" and away");
        if(two) assert.deepEqual(fs.readFileSync(logo),Buffer.from([0,some?2:3]));
      };
      check();
      await act(result,"undo");
      assert.equal(fs.readFileSync(page,"utf8"),original);
      if(two) assert.deepEqual(fs.readFileSync(logo),Buffer.from([0,2]));
      assert.ok(!fs.existsSync(path.join(directory,"other")));
      await act(result,"putBack");
      check();
      assert.equal(prompts().length,retry||restart||edit?2:1);
      return;
    }
    write(path.join(directory,"page"),own);
    await tripLeg(third??there,other??target,id,origin,true);
    const landing=await openTrip(source,id,"landing");
    assert.equal(landing.state,"landed",JSON.stringify(landing));
    assert.ok(Buffer.byteLength(JSON.stringify(landing))<1024);
    assert.equal(atTrip(here,id),directory);
    if(third&&!tracked) assert.equal(fs.readFileSync(path.join(directory,"preserved"),"utf8"),"draft before departure");
    if(third && tracked) assert.ok(landing.words.includes(trip + "/work"), landing.words);
    if(mode==="plain"){
      assert.ok(landing.from);
      assert.deepEqual(landing.stays,{files:["alias"],count:1});
      assert.equal(fs.existsSync(path.join(directory,"alias")),false);
      await until(()=>!fs.existsSync(copy),"The plain copy wasn't retired");
      const trash=path.join(there.home,"trash");
      const kept=fs.readdirSync(trash).find(n=>n.endsWith("-trip-"+trip));
      assert.equal(fs.readlinkSync(path.join(trash,kept,"work/alias")),"page");
    }
    const read=()=>fs.readFileSync(path.join(directory,"page"),"utf8");
    assert.equal(read(),own.replace("one","ONE"));
    if(tracked){
      assert.equal(git(directory,"log","-1","--format=%s"),"away");
      assert.equal(git(directory,"show",":new"),"staged");
      assert.equal(fs.readFileSync(path.join(directory,"new"),"utf8"),"working");
    }
    const action=async (action,state)=>{
      const r=await request(source,"POST","kuvo/landings/"+landing.id+"/action",{action});
      assert.equal(r.status,200,r.text);
      assert.equal(r.json.landing.state,state,r.text);
    };
    await action("undo","undone");
    await action("undo","undone");
    assert.equal(read(),own);
    if(tracked)assert.equal(git(directory,"log","-1","--format=%s"),"initial");
    await action("putBack","landed");
    assert.equal(read(),own.replace("one","ONE"));
  });
}

for (const git of [false,true]) {
  test("an older placement leaves the original alone " + (git ? "with Git" : "without Git"),{timeout:90000},async t=>{
    const {computer,relay}=await agentBench(t);
    const here=await computer("original"),there=await computer("copy");
    const {main}=seedPeerSetup(here.home,relay.url);
    seedPeerSetup(there.home,relay.url,2);
    const directory=path.join(here.env.HOME,"website"),copy=path.join(there.env.HOME,"copy");
    const id="ses_legacyProject", page="one\ntwo\nthree\nfour\nfive\n";
    const run=(folder,...args)=>{
      const r=spawnSync("git",["-c","user.name=Test","-c","user.email=test@example.invalid",...args],{cwd:folder,env:here.env,encoding:"utf8"});
      assert.equal(r.status,0,r.stderr);
      return r.stdout.trim();
    };
    write(path.join(directory,"page"),page);
    let head=null;
    if(git){
      run(directory,"init","-q","-b","main");
      run(directory,"add","page");
      run(directory,"commit","-qm","before");
      run(directory,"clone","-q","--no-local",directory,copy);
      head=run(copy,"rev-parse","HEAD");
    }
    const base=git?{}:{page:createHash("sha256").update(page).digest("hex")};
    write(path.join(directory,"local"),"local work");
    write(path.join(copy,"page"),"changed there");
    write(path.join(here.home,"box/projects.json"),JSON.stringify({version:1,projects:[{directory,name:"website",id:"prj_web"}]}));
    write(path.join(there.home,"box/placements.json"),JSON.stringify({formatVersion:1,placements:[
      {id:"plc_first",from:main.key,source:directory,sourceId:"prj_web",name:"website",directory:copy,how:"copy",state:"ready",placed:{head,files:base},sessions:[id]}
    ]}));
    there.agents.seed(id,{directory:copy});
    const [home,away]=await Promise.all([here.start().ready(),there.start().ready()]);
    await readyToMove(away,id,main);
    // The peer can advertise moves before the local list publishes this
    // seeded conversation. The very first open must then show the placement.
    await until(async () => (await request(away, "GET", "kuvo/sessions/" + id + "/location")).json?.place === "agents",
      "The copy never listed the placed conversation", 15000, 100);
    const earlier=await request(away,"GET","kuvo/sessions/"+id+"/open?takes=1");
    assert.equal(earlier.status,200,earlier.text);
    assert.equal(earlier.json.project?.placement,"plc_first",earlier.text);
    const places=await request(away,"GET","kuvo/moves/places?kind=chat&id="+id);
    assert.match(earlier.json.project.shown.words,/older version/);
    assert.ok(!earlier.json.project.home && !earlier.json.project.shown.action);
    assert.ok(!places.json.places.find(p=>p.key===main.key)?.home);
    if (!git && process.platform!=="win32") {
      fs.unlinkSync(path.join(copy,"page"));
      fs.symlinkSync("missing",path.join(copy,"page"));
    }
    await tripLeg(there,away,id,main,false);
    await openTrip(home,id,"home");
    assert.notEqual(atTrip(here,id),directory);
    assert.ok(fs.existsSync(copy));
    assert.equal(fs.readFileSync(path.join(directory,"local"),"utf8"),"local work");
    assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),page);
  });
}

test("a settings path replaced by a tracked link cannot strand the switch", {
  skip:process.platform==="win32",timeout:90000
},async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("link-source"),there=await computer("link-target");
  const {main,member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_linkSettings",directory=path.join(here.env.HOME,"site");
  const git=(...args)=>{
    const result=spawnSync("git",["-c","user.name=Test","-c","user.email=test@example.invalid",...args],
      {cwd:directory,env:{...here.env,GIT_CONFIG_NOSYSTEM:"1"},encoding:"utf8"});
    assert.equal(result.status,0,result.stderr);
  };
  write(path.join(directory,"api/.env"),"private");
  write(path.join(directory,"other/page"),"public");
  git("init","-q","-b","main");
  git("add","other");
  git("commit","-qm","folder");
  here.agents.seed(id,{directory});
  const from=here.start(),to=there.start();
  const [source]=await Promise.all([from.ready(),to.ready()]);
  await readyToMove(source,id,member);
  const env=(await request(source,"GET","kuvo/moves/places?kind=chat&id="+id)).json.project.env;
  assert.deepEqual(env.files,["api/.env"]);
  const held=[];
  const release=relay.intercept(Buffer.from(member.address,"base64url"),Buffer.from(main.address,"base64url"),
    packet=>{held.push(packet);return true;});
  t.after(release);
  const start=await request(source,"POST","kuvo/moves",{kind:"chat",id,to:member.key,project:true,receipt:true,
    env:true,envFiles:env.files,envIdentity:env.identity});
  assert.equal(start.status,202,start.text);
  const move=start.json.move.id;
  fs.renameSync(path.join(directory,"api"),directory+"-settings");
  fs.symlinkSync("other",path.join(directory,"api"));
  git("add","api");
  git("commit","-qm","link");
  release();
  for(const packet of held)relay.replay(packet);
  const result=await until(async()=>{
    const receipt=await request(source,"GET","kuvo/moves/receipt?id="+move);
    return receipt.json.state!=="moving"&&receipt.json;
  },()=>from.log()+to.log(),25000);
  assert.equal(result.state,"failed",JSON.stringify(result));
  assert.ok(hasAgentSession(here,id));
  assert.ok(!fs.existsSync(path.join(there.home,"run/trips",move,"work/other/.env")));
  assert.ok(!fs.existsSync(path.join(directory,"other/.env")));
});

test("a settings yes cannot follow the same names into a replacement folder", {timeout:60000}, async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("question"), there=await computer("destination");
  const {member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_settingsFolder",directory=path.join(here.env.HOME,"site");
  const settings=path.join(directory,"api/.env");
  write(settings,"approved");
  here.agents.seed(id,{directory});
  const [source]=await Promise.all([here.start().ready(),there.start().ready()]);
  await readyToMove(source,id,member);
  const ask=async()=> (await request(source,"GET","kuvo/moves/places?kind=chat&id="+id)).json.project.env;
  const before=await ask();
  assert.deepEqual(before.files,["api/.env"]);
  fs.renameSync(directory,directory+"-previous");
  write(settings,"not approved");
  const body={kind:"chat",id,to:member.key,project:true,receipt:true,env:true,envFiles:before.files};
  for (const envIdentity of [before.identity,undefined]) {
    const result=await request(source,"POST","kuvo/moves",{...body,envIdentity});
    assert.equal(result.status,409,result.text);
    assert.equal(result.json.reason,"settings");
  }
  const after=await ask();
  assert.deepEqual(after.files,before.files);
  assert.ok(before.identity && after.identity && before.identity!==after.identity);
  assert.deepEqual((await request(source,"GET","kuvo/moves")).json.moves,[]);
  assert.ok(!hasAgentSession(there,id));
});

test("a project approval freezes only the listed settings before the step", {timeout:90000}, async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("settings-here"), there=await computer("settings-there");
  const {member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_settings", directory=path.join(here.env.HOME,"site");
  const secret=randomBytes(48).toString("hex");
  write(path.join(directory,"page"),"first");
  write(path.join(directory,".env"),secret);
  here.agents.seed(id,{directory,title:id});
  const from=here.start(),to=there.start();
  const [source]=await Promise.all([from.ready(),to.ready()]);
  await readyToMove(source,id,member);
  await here.agents.holdTurn(id);
  const places=await request(source,"GET","kuvo/moves/places?kind=chat&id="+id);
  const envFiles=places.json.project.env.files;
  assert.deepEqual(envFiles,[".env"]);
  const body={kind:"chat",id,to:member.key,project:true,env:true,envFiles,envIdentity:places.json.project.env.identity,receipt:true};
  for (const names of [undefined,[".env.previous"]]) {
    const refused=await request(source,"POST","kuvo/moves",{...body,envFiles:names});
    assert.equal(refused.status,409,refused.text);
    assert.equal(refused.json.reason,"settings");
    assert.equal(refused.json.field,undefined);
    assert.match(refused.json.message,/settings files/i);
    assert.doesNotMatch(refused.json.message,/Open Runs on|Open Take Along/);
  }
  const start=await request(source,"POST","kuvo/moves",body);
  assert.equal(start.status,202,start.text);
  const receipt=async fn=>until(async()=>{
    const reply=await request(source,"GET","kuvo/moves/receipt?id="+start.json.move.id);
    assert.notEqual(reply.json.state,"failed",reply.text);
    return fn(reply.json)&&reply.json;
  },()=>from.log()+to.log(),40000);
  await receipt(row=>row.move?.phase==="step");
  write(path.join(directory,".env"),"changed");
  write(path.join(directory,".env.production"),"new");
  await here.agents.finishTurn(id);
  const done=await receipt(row=>row.state==="done");
  assert.deepEqual(done.stays,{files:[".env",".env.production"],count:2});
  const work=readJSON(path.join(agentFolder(there),id,"session.json")).location.directory;
  assert.ok(fs.readFileSync(path.join(work,".env"),"utf8")===secret);
  assert.ok(!fs.existsSync(path.join(work,".env.production")));
  assert.ok(!from.log().includes(secret)&&!to.log().includes(secret));
});

for (const mode of ["undo", "revert here", "revert away", "new session", "combine rename", "combine unavailable", ...(process.platform === "win32" ? [] : ["later exclusion"])]) {
  test("a shared visiting copy remembers its last return after "+mode, {timeout:130000}, async t=>{
    const {computer,relay}=await agentBench(t);
    const here=await computer("shared-home"),there=await computer("shared-away");
    const {main,member}=seedPeerSetup(here.home,relay.url);
    seedPeerSetup(there.home,relay.url,2);
    const id="ses_firstTrip", next="ses_secondTrip", directory=path.join(here.env.HOME,"site");
    const combine=mode.startsWith("combine ");
    const name=combine?"src/page":"page";
    const page=path.join(directory,name);
    write(page,"original");
    if(combine) write(path.join(directory,"src/added"),"existing");
    here.agents.seed(id,{directory});
    const side="ses_waitingSide";
    if(mode==="combine unavailable") here.agents.seed(side,{directory,metadata:{kuvo:{sideOf:id}}});
    if(mode!=="new session")here.agents.seed(next,{directory});
    const src=here.start(), dest=there.start();
    const [home,away]=await Promise.all([src.ready(),dest.ready()]);
    await readyToMove(home,id,member);
    const move=await request(home,"POST","kuvo/moves",{kind:"chat",id,to:member.key,project:true,
      with:mode==="new session"?[]:[next],receipt:true});
    assert.equal(move.status,202,move.text);
    await openTrip(away,id,"home");
    const folder=atTrip(there,id);
    let visitor=away;
    if(mode==="new session"){
      await dest.stop();
      there.agents.seed(next,{directory:folder});
      visitor=await there.start().ready();
    }else await openTrip(away,next,"home");
    write(path.join(folder,name),"night");
    write(path.join(folder,combine?"src/added":"added"),"new");
    if(combine){
      write(page,"home");
      here.agents.script("Combine the project files",[{until:"fail-combine"},{error:{code:-32603,message:"Model unavailable"}}]);
    }
    await tripLeg(there,visitor,id,main,true);
    if(combine){
      const turns=()=>here.agents.inputs().filter(text=>text.includes("Combine the project files"));
      await until(()=>turns().length===1,"The combine never started");
      const rename=mode==="combine rename";
      const message={id:"msg_whenFree",text:"Continue working on something else"};
      if(rename) fs.renameSync(path.join(directory,"src"),path.join(directory,"moved"));
      const route="kuvo/sessions/"+(rename?id:side)+"/queue";
      const queued=await request(home,"POST",route+"/add",message);
      assert.equal(queued.status,200,queued.text);
      assert.equal(queued.json.waits,true,queued.text);
      here.agents.go("fail-combine");
      const waiting=await until(async()=>{
        const card=await openTrip(home,id,"landing");
        return card.state==="waits"&&card;
      },"No retry offered after the agent failed");
      assert.deepEqual(waiting.actions.map(a=>a.id),["retry","undo"]);
      const saved=path.join(here.home,"run/trips",waiting.id,"landing/away",name);
      if(rename){
        const action=how=>request(home,"POST","kuvo/landings/"+waiting.id+"/action",{action:how});
        assert.equal((await action("undo")).status,409);
        // A failed turn may have paused its own queue. Resume must work even after Undo was declined.
        let queue;
        const heard=()=>here.agents.inputs().some(text=>text.includes(message.text));
        await until(async()=>{
          queue=await request(home,"GET",route+"?items=1");
          return queue.json?.paused||heard();
        },()=>queue.text+" "+JSON.stringify(here.agents.inputs())+src.log());
        if(queue.json.paused){
          const resumed=await request(home,"POST",route+"/resume",{});
          assert.equal(resumed.status,200,resumed.text);
          await until(heard,"The session is still held");
        }
        assert.equal((await action("retry")).status,200);
        const done=await until(async()=>{
          const card=await openTrip(home,id,"landing");
          return card.state!=="combining"&&card;
        },"The rename left the return stuck");
        assert.equal(done.state,"landed",JSON.stringify(done));
        assert.deepEqual(done.left,[name]);
        assert.match(done.words,/src\/page.*stayed as it was here/);
        assert.equal(fs.readFileSync(path.join(directory,"moved/page"),"utf8"),"home");
        assert.ok(!fs.existsSync(page));
      }else{
        const words="Continue without combining";
        const sent=await request(home,"POST","kuvo/sessions/"+id+"/send",{id:"msg_afterFailedCombine",words},agentHeaders);
        assert.equal(sent.status,200,sent.text);
        for(const line of [message.text,words]){
          await until(()=>here.agents.inputs().some(text=>text.includes(line)),
            ()=>line+" never reached the agent. "+sent.text+src.log());
        }
        write(path.join(folder,"src/next"),"next");
        await tripLeg(there,visitor,next,main,true);
        const second=await openTrip(home,next,"landing");
        assert.equal(second.state,"landed",JSON.stringify(second));
        assert.equal(fs.readFileSync(path.join(directory,"src/next"),"utf8"),"next");
        assert.equal(fs.readFileSync(page,"utf8"),"home");
        const old=await request(home,"GET","kuvo/sessions/"+id+"/open?takes=1");
        assert.equal(old.status,200,old.text);
        assert.ok(!old.json.landing,old.text);
      }
      assert.equal(turns().length,1,JSON.stringify(turns()));
      assert.equal(fs.readFileSync(saved,"utf8"),"night");
      return;
    }
    const first=await openTrip(home,id,"landing");
    assert.equal(first.state,"landed");
    assert.equal(fs.readFileSync(page,"utf8"),"night");
    if(mode==="undo"){
      const undo=await request(home,"POST","kuvo/landings/"+first.id+"/action",{action:"undo"});
      assert.equal(undo.status,200,undo.text);
    }else if(mode==="new session"){
      write(path.join(folder,"page"),"day");
    }else if(mode==="later exclusion"){
      for(const name of ["page","added"]){
        fs.unlinkSync(path.join(folder,name));
        fs.symlinkSync("outside",path.join(folder,name));
      }
    }else{
      const where=mode==="revert here"?directory:folder;
      write(path.join(where,"page"),"original");
      fs.unlinkSync(path.join(where,"added"));
    }
    await tripLeg(there,visitor,next,main,true);
    const second=await openTrip(home,next,"landing");
    assert.equal(second.state,"landed",JSON.stringify(second));
    if(mode==="later exclusion"){
      assert.equal(fs.readFileSync(page,"utf8"),"night");
      assert.equal(fs.readFileSync(path.join(directory,"added"),"utf8"),"new");
      assert.equal(second.files,0);
      return;
    }
    assert.equal(fs.readFileSync(page,"utf8"),mode==="new session"?"day":"original");
    assert.equal(fs.existsSync(path.join(directory,"added")),mode==="new session");
  });
}

for(const tracked of [false,true]){
  test("a new placement starts as a trip "+(tracked?"with Git":"in a plain folder"),{timeout:100000},async t=>{
    const {computer,relay}=await agentBench(t);
    const here=await computer("first-home"), there=await computer("first-away");
    const {main}=seedPeerSetup(here.home,relay.url);
    seedPeerSetup(there.home,relay.url,2);
    const id="ses_startedThere", directory=path.join(here.env.HOME,"site");
    write(path.join(directory,"page"),"home");
    if(tracked){
      for(const args of [["init","-q","-b","main"],["add","page"],["commit","-qm","original"]]){
        const r=spawnSync("git",["-c","user.name=Test","-c","user.email=test@example.invalid",...args],{cwd:directory,env:here.env,encoding:"utf8"});
        assert.equal(r.status,0,r.stderr);
      }
    }
    write(path.join(directory,".env"),"private");
    write(path.join(here.home,"box/projects.json"),JSON.stringify({version:1,projects:[{directory,name:"website",id:"prj_web",copyEnv:true}]}));
    write(path.join(directory,".env.production"),"new private settings");
    const old=path.join(there.env.HOME,"old");
    write(path.join(old,"page"),"other work");
    write(path.join(there.home,"box/placements.json"),JSON.stringify({formatVersion:1,placements:[
      {id:"plc_old",from:main.key,source:directory,sourceId:"prj_web",name:"website",directory:old,how:"copy",state:"ready",placed:{files:{}},sessions:["ses_beta"]}
    ]}));
    there.agents.seed("ses_readyStart",{directory:there.env.HOME});
    const dst=there.start(),away=await dst.ready();
    // A's capabilities are unknown on the first request in the plain case.
    let home;
    if(tracked){
      home=await here.start().ready();
      await readyToMove(away,"ses_readyStart",main);
    }
    const start=await request(away,"POST","kuvo/projects/place",{from:main.key,source:directory});
    assert.equal(start.status,202,start.text);
    assert.notEqual(start.json.placement.id,"plc_old");
    if(!tracked)home=await here.start().ready();
    assert.equal(fs.readFileSync(path.join(old,"page"),"utf8"),"other work");
    let placement;
    await until(async()=>{
      const answer=await request(away,"GET","kuvo/projects/placements");
      placement=answer.json.placements?.find(p=>p.id===start.json.placement.id);
      assert.notEqual(placement?.state,"failed",answer.text);
      return placement?.state==="ready";
    },()=>JSON.stringify(placement),30000);
    const folder=placement.directory;
    const copy="mov_"+placement.id.slice(4);
    for(const owner of [here,there]){
      const base=path.join(owner.home,"run/trips",copy);
      assert.ok(fs.existsSync(path.join(base,"base.json")),"missing trip snapshot at first start");
      assert.ok(fs.existsSync(path.join(base,"admitted")));
    }
    assert.equal(fs.readFileSync(path.join(folder,"page"),"utf8"),"home");
    for(const dir of [old,folder]){
      assert.ok(!fs.existsSync(path.join(dir,".env")));
      assert.ok(!fs.existsSync(path.join(dir,".env.production")));
    }
    await dst.stop();
    there.agents.seed(id,{directory:folder});
    const visitor=await there.start().ready();
    write(path.join(folder,"page"),"away");
    await tripLeg(there,visitor,id,main,true);
    const result=await openTrip(home,id,"landing");
    assert.equal(result.state,"landed");
    assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),"away");
    await request(home,"POST","kuvo/landings/"+result.id+"/action",{action:"undo"});
    assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),"home");
  });
}

test("a returning project with a missing disk can continue in a separate folder", {timeout:100000}, async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("disk-home"),there=await computer("disk-away");
  const {main,member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_external",directory=path.join(here.env.HOME,"drive");
  write(path.join(directory,"page"),"original");
  here.agents.seed(id,{directory});
  here.env.KUVO_TEST_HOLD_TRIP="activation";
  const source=here.start();
  const [home,away]=await Promise.all([source.ready(),there.start().ready()]);
  await tripLeg(here,home,id,member);
  await openTrip(away,id,"home");
  write(path.join(atTrip(there,id),"page"),"night");
  await readyToMove(away,id,main);
  const back=await request(away,"POST","kuvo/moves",{kind:"chat",id,to:main.key,project:true,receipt:true});
  assert.equal(back.status,202,back.text);
  const move=back.json.move.id;
  const journal=path.join(here.home,"run/moves",move+".json");
  await until(()=>fs.existsSync(journal)&&readJSON(journal).activation,()=>source.log(),30000);
  await source.stop();
  delete here.env.KUVO_TEST_HOLD_TRIP;
  assert.equal(readJSON(path.join(here.home,"run/trips",move,"landing/state.json")).phase,"Prepared");
  fs.renameSync(directory,directory+"-unmounted");
  write(path.join(directory+"-unmounted","page"),"new local edit");
  const again=await here.start().ready();
  const waits=await until(async()=>{
    const result=await openTrip(again,id,"landing");
    return result.state==="waits"&&result;
  },"The interrupted return did not resume",15000);
  assert.deepEqual(waits.actions.map(a=>a.id),["retry","separateFolder"]);
  assert.ok(!("files" in waits));
  for(let attempt=0;attempt<2;attempt++){
    const reply=await request(again,"POST","kuvo/landings/"+move+"/action",{action:"separateFolder"});
    assert.equal(reply.status,200,reply.text);
    assert.equal(reply.json.landing.state,"landed");
  }
  const recovered=atTrip(here,id);
  assert.notEqual(recovered,directory);
  assert.equal(fs.readFileSync(path.join(recovered,"page"),"utf8"),"night");
  assert.equal(fs.readFileSync(path.join(directory+"-unmounted","page"),"utf8"),"new local edit");
  assert.ok(!fs.existsSync(directory));
});

for (const splitAfter of [false,true]) test("two visiting folders of one departure do not undo each other "+(splitAfter?"after Undo":"before returning"), {timeout:150000}, async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("home"),there=await computer("second"),extra=await computer("third");
  const {main,member,spare}=seedPeerSetup(here.home,relay.url,1,3);
  seedPeerSetup(there.home,relay.url,2,3);
  seedPeerSetup(extra.home,relay.url,3,3);
  const id="ses_firstCopy", next="ses_nextCopy", directory=path.join(here.env.HOME,"site");
  write(path.join(directory,"page"),"original");
  for(const key of [id,next])here.agents.seed(key,{directory});
  const [home,away,other]=await Promise.all([here.start().ready(),there.start().ready(),extra.start().ready()]);
  await readyToMove(home,id,member);
  const move=await request(home,"POST","kuvo/moves",{kind:"chat",id,to:member.key,project:true,with:[next],receipt:true});
  assert.equal(move.status,202,move.text);
  await openTrip(away,id,"home");
  await openTrip(away,next,"home");
  if (splitAfter) {
    write(path.join(atTrip(there,id),"page"),"night");
    write(path.join(atTrip(there,id),"recording"),randomBytes(256*1024));
    await tripLeg(there,away,id,main,true);
    const first=await openTrip(home,id,"landing");
    const undo=await request(home,"POST","kuvo/landings/"+first.id+"/action",{action:"undo"});
    assert.equal(undo.status,200,undo.text);
    assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),"original");
  }
  await tripLeg(there,away,next,spare);
  await openTrip(other,next,"home");
  if (splitAfter) {
    write(path.join(atTrip(extra,next),"third"),"from third");
    await tripLeg(extra,other,next,main,true);
    const result=await openTrip(home,next,"landing");
    assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),"original");
    assert.ok(!fs.existsSync(path.join(directory,"recording")));
    assert.equal(fs.readFileSync(path.join(directory,"third"),"utf8"),"from third");
    assert.equal(result.files,1);
    const first=readJSON(path.join(extra.home,"run/trips",result.id,"pass-0.json"));
    assert.ok(first.pack.size<1024,"sent the recording again: "+first.pack.size);
    return;
  }
  write(path.join(atTrip(there,id),"second"),"from second");
  write(path.join(atTrip(extra,next),"third"),"from third");
  await tripLeg(there,away,id,main,true);
  await openTrip(home,id,"landing");
  await tripLeg(extra,other,next,main,true);
  await openTrip(home,next,"landing");
  assert.equal(fs.readFileSync(path.join(directory,"second"),"utf8"),"from second");
  assert.equal(fs.readFileSync(path.join(directory,"third"),"utf8"),"from third");
});

for (const visiting of [true,false]) test("a replacement folder cannot supply "+(visiting?"a return":"settings under the same names"), {timeout:80000}, async t=>{
  const {computer,relay}=await agentBench(t);
  const here=await computer("stamp-home"), there=await computer("stamp-away");
  const {main,member}=seedPeerSetup(here.home,relay.url);
  seedPeerSetup(there.home,relay.url,2);
  const id="ses_stamp", directory=path.join(here.env.HOME,"site");
  write(path.join(directory,"page"),"before");
  write(path.join(directory,"api/.env"),"before");
  here.agents.seed(id,{directory});
  const [home,away]=await Promise.all([here.start().ready(),there.start().ready()]);
  if (visiting) {
    await tripLeg(here,home,id,member);
    await openTrip(away,id,"home");
  }
  const [source,to,folder]=visiting?[away,main,atTrip(there,id)]:[home,member,directory];
  await readyToMove(source,id,to);
  const places=await request(source,"GET","kuvo/moves/places?kind=chat&id="+id);
  fs.renameSync(folder,folder+"-original");
  write(path.join(folder,"api/.env"),"replacement");
  write(path.join(folder,"unrelated"),"other project");
  const answer=await request(source,"POST","kuvo/moves",{kind:"chat",id,to:to.key,project:true,receipt:true,
    ...(visiting?{}:{env:true,envFiles:places.json.project.env.files,envIdentity:places.json.project.env.identity})});
  assert.equal(answer.status,409,answer.text);
  if (!visiting) assert.equal(answer.json.reason,"settings",answer.text);
  else {
    assert.equal(fs.readFileSync(path.join(directory,"page"),"utf8"),"before");
    assert.match(answer.json.message,/folder/i);
    assert.ok(!fs.existsSync(path.join(directory,"unrelated")));
  }
});

test("a failed first copy holds its first message through cancellation and a restart", { timeout: 110000 }, async t => {
  const { computer, relay } = await agentBench(t);
  const here = await computer("reservation-source"), there = await computer("reservation-visitor");
  const { main, member } = seedPeerSetup(here.home, relay.url);
  seedPeerSetup(there.home, relay.url, 2);
  const folder = path.join(here.env.HOME, "website");
  write(path.join(folder, "page"), "keep");
  const git = spawnSync("git", ["init", "-q"], { cwd:folder, env:here.env });
  assert.equal(git.status, 0);
  const busy = path.join(folder, ".git/MERGE_HEAD");
  write(busy, "merging");
  write(path.join(here.home, "box/projects.json"), JSON.stringify({version:1, projects:[{directory:folder, id:"prj_web"}]}));
  there.agents.seed("ses_online", {directory:there.env.HOME});
  const source = here.start(), destination = there.start();
  await source.ready();
  let resident = await destination.ready();
  await readyToMove(resident, "ses_online", main);
  const started = await request(resident, "POST", "kuvo/sessions", {
    project:{from:main.key, source:folder}, model:{providerID:"antigravity", id:"acp-test"}
  }, {"x-kuvo-from":"app"});
  assert.equal(started.status, 200, started.text);
  const placements = "kuvo/projects/placements";
  let p;
  async function waitFor(state) {
    await until(async () => {
      p = (await request(resident, "GET", placements)).json.placements.find(row => row.source === folder);
      return p?.state === state;
    }, () => JSON.stringify(p), 24000);
  }
  await waitFor("failed");
  const session = "kuvo/sessions/" + started.json.session;
  const message = {id:"msg_onArrival",text:"First turn after the files arrive"};
  const first = await request(resident, "POST", session + "/queue/add", message);
  assert.equal(first.status, 200, first.text);
  assert.equal(first.json.waits, true, first.text);
  const key = "mov_" + p.id.slice(4);
  const trip = path.join(here.home, "run/trips", key);
  assert.ok(fs.existsSync(trip + ".json"));
  const cancel = await request(resident, "POST", placements + "/" + p.id + "/action", {computer:member.key, action:"cancel"});
  assert.equal(cancel.status, 200, cancel.text);
  await until(() => fs.existsSync(path.join(trip, "aborted")) && !fs.existsSync(trip + ".json"), "Source kept the cancelled copy");
  await destination.stop();
  fs.unlinkSync(busy);
  resident = await there.start().ready();
  await readyToMove(resident, "ses_online", main);
  const queued = await request(resident, "GET", session + "/queue?items=1");
  assert.ok(queued.json.waiting?.some(item => item.id === message.id), queued.text);
  assert.ok(!there.agents.prompts().some(text => text.includes(message.text)));
  const retry = await request(resident, "POST", placements + "/" + p.id + "/retry", {});
  assert.equal(retry.status, 200, retry.text);
  await waitFor("ready");
  assert.equal(fs.readFileSync(path.join(started.json.folder, "page"), "utf8"), "keep");
  await until(() => there.agents.prompts().some(text => text.includes(message.text)), "First message never resumed");
  assert.equal(there.agents.prompts().filter(text => text.includes(message.text)).length,1);
});
