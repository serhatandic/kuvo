// A local draft is acknowledged from disk, then confirmed after a broken handoff. The
// conversations are a coding agent's (the scripted Antigravity, `acp.mjs`), on each computer.
import assert from "node:assert/strict";
import { test } from "node:test";
import fs from "node:fs";
import path from "node:path";
import { randomBytes } from "node:crypto";
import { pathToFileURL } from "node:url";
import { openLine, readJSON, relayAddress, request, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { parkedTimers } from "./idle-counter.mjs";
import { receipts } from "./line.mjs";
import { draw, thinClient } from "./thin-client.mjs";

const headers = { "x-kuvo-from": "app" };
const notSent = "Not sent yet · waiting to reach Owner";
const saysNotSent = text => text === notSent;
const words = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
/** How often `text` was asked of the agent: as a prompt's own words, or, where its turn was stopped
 * before the agent had it (a Send Now right after), among what the next prompt says never reached it.
 * Words quoted as history aren't asked again. */
const heard = (agents, text) => agents.prompts().flatMap(prompt => {
  const [input, ...before] = prompt.split("\n\nUser message:\n").reverse();
  const missed = before.map(history => history.split("Earlier messages that didn't reach an agent, in order.")[1] ?? "");
  return [input.includes(text), ...missed.map(words => words.includes(`[You]\n${text}`))];
}).filter(Boolean).length;
async function reached(agents, text, why) {
  await until(() => heard(agents, text) > 0, why, 20000);
  assert.equal(heard(agents, text), 1, text);
}

// Acceptance can precede the read that places the row. Check the unsorted transcript once it arrives.
async function inOrder(two, session, ids) {
  const users = await until(async () => {
    const rows = await two.owner.agents.users(two.ownerRecord, session);
    return rows.length >= ids.length && rows;
  }, "The delivered messages did not appear in " + session, 20000);
  assert.deepEqual(users, ids);
}
/** Sends a draft from the listing computer to `session` on its owner: its receipt's operation. */
const sender = (two, session) => async (id, text) => {
  const saved = await two.primary("POST", `kuvo/sessions/${session}/delivery?computer=${two.key}`, { id, text, message: {} }, headers);
  assert.equal(saved.status, 202, saved.text);
  return saved.json.operation;
};
/** Waits `ms` for the owner to have accepted `operation`. */
const committed = (two, operation, why, ms) => until(async () =>
  (await two.primary("GET", "kuvo/data/messages/" + operation, undefined, headers)).json?.status === "committed", why, ms, 100);

/** A whole burst shares one deadline, not five seconds for each message. */
async function committedTogether(two, operations, at, why) {
  await until(async () => {
    try {
      return (await Promise.all(operations.map(operation =>
        two.primary("GET", "kuvo/data/messages/" + operation, undefined, headers, 1000))))
        .every(receipt => receipt.json?.status === "committed");
    } catch (error) {
      // The HTTP server can still be waking with the sender process.
      if (error.name === "TimeoutError" || error.name === "AbortError") return false;
      throw error;
    }
  }, why, Math.max(0, 5000 - (performance.now() - at)), 50);
  assert.ok(performance.now() - at < 5500, why);
}

/**
 * Two computers in one setup, the conversations on the owner's agents (seeded once it joined: a
 * computer with conversations of its own can't join). Drafts sent from the listing computer while
 * the owner is away wait there. The caller may name one conversation or several.
 */
async function pair(t, session, steps) {
  const sessions = Array.isArray(session) ? session : [session];
  const { computer, leases, relay } = await bench(t, { agents: true });
  const listing = await computer("Listing");
  const owner = await computer("Owner");
  let listingBox = listing.start();
  let listingRecord = await listingBox.ready();
  let primary = listing.connect(listingRecord);
  const setup = await primary("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invitation = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invitation.status, 201, invitation.text);
  await until(() => leases.leaseFor(setup.json.setup), "The listing computer did not claim its setup.");
  const joined = await owner.join(invitation.json.code);
  assert.equal(joined.code, 0, joined.log);
  for (const id of sessions) owner.agents.seed(id, { directory: owner.home });
  for (const [text, script] of Object.entries(steps ?? {})) owner.agents.script(text, script);
  let ownerBox = owner.start();
  let ownerRecord = await ownerBox.ready();
  const target = owner.connect(ownerRecord);
  const membership = await target("GET", "kuvo/setup");
  assert.equal(membership.status, 200, membership.text);
  const key = membership.json.you.key;
  const local = await target("GET", "kuvo/sessions/list");
  assert.equal(local.status, 200, local.text);
  for (const id of sessions) {
    await until(async () => {
      const scope = await primary("GET", `kuvo/sessions/${id}/submissions?scope=1`, undefined, headers);
      return scope.json?.currentOwner === key && scope.json.canSubmit;
    }, `The listing computer did not learn the owner of ${id}.`, 30000, 50);
  }
  return {
    listing, owner, key, relay, setup: setup.json.setup,
    get primary() { return primary; },
    get listingRecord() { return listingRecord; },
    get ownerRecord() { return ownerRecord; },
    stopOwner: () => ownerBox.stop(),
    async startOwner() { ownerBox = owner.start(); ownerRecord = await ownerBox.ready(); return ownerRecord; },
    async restartListing() {
      listingBox.child.kill("SIGKILL");
      await listingBox.exited;
      listingBox = listing.start();
      listingRecord = await listingBox.ready();
      primary = listing.connect(listingRecord);
      return primary;
    },
  };
}

test("delivery recovery parks with no saved drafts", { timeout: 30000 }, async t => {
  await parkedTimers(t, ["delivery.recovery"], 6500);
});

test("two computers deliver addressed drafts and recover the original scoped receipt", { timeout: 90000 }, async t => {
  const session = "ses_addressed";
  const base = "kuvo/sessions/" + session;
  const two = await pair(t, session);
  const { primary, listing, owner, key, setup } = two;
  const scopedId = "msg_remoteScope";
  const submission = [setup, key, scopedId].join(".");
  const scoped = { id: scopedId, submission, text: "Keep my scoped receipt", message: {} };
  const save = await primary("POST", base + "/submit", scoped, headers);
  assert.equal(save.status, 202, save.text);
  const received = await until(async () => {
    const response = await primary("GET", base + "/submissions/" + submission, undefined, headers);
    return response.json?.outcomes?.find(row => row.status === "committed" && row.evidence === "owner");
  }, "The authenticated owner receipt did not arrive.", 22000, 150);
  assert.equal(received.effect.message, scopedId);
  const receipt = await primary("GET", "kuvo/data/messages/" + save.json.operation, undefined, headers);
  assert.equal(receipt.status, 200, receipt.text);
  assert.equal(receipt.json.submission, submission);
  assert.equal(receipt.json.status, "committed");
  const replay = await primary("POST", base + "/submit", scoped, headers);
  assert.equal(replay.status, 200, replay.text);
  assert.equal(replay.json.message, scopedId);

  const text = { id: "msg_oldAddressed", words: "An addressed message" };
  const legacy = await primary("POST", `kuvo/data/messages?session=${session}&computer=${key}`, text, headers);
  assert.equal(legacy.status, 202, legacy.text);
  const draft = { id: "msg_addressedDraft", text: "With an attachment", message: { files: [
    { name: "notes.txt", uri: "data:text/plain;base64," + Buffer.alloc(160000, 88).toString("base64") },
  ] } };
  const saved = await primary("POST", base + "/delivery?computer=" + key, draft, headers);
  assert.equal(saved.status, 202, saved.text);
  for (const operation of [legacy.json.operation, saved.json.operation]) {
    await until(async () => {
      const receipt = await primary("GET", "kuvo/data/messages/" + operation, undefined, headers);
      return receipt.json?.status === "committed";
    }, "An addressed delivery did not settle its receipt.", 22000, 150);
  }
  // (A receipt settles once its conversation's line has it; its agent takes it in its turn.)
  for (const said of [scoped.text, text.words, draft.text]) await reached(owner.agents, said, `"${said}" never reached the agent.`);
  for (const said of [scoped.text, text.words, draft.text]) assert.equal(heard(owner.agents, said), 1, said);
  await inOrder(two, session, [scopedId, text.id, draft.id]);
  assert.deepEqual(listing.agents.prompts(), []);
});

test("a saved draft replies before the agent and settles its original receipt after restart", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("engine-delivery");
  const session = "ses_delivery";
  const base = "kuvo/sessions/" + session;
  here.agents.seed(session, { directory: here.home });
  // (The agent takes it and is still on it when the box stops.)
  here.agents.script("Saved before", [words("Working"), "hang"]);
  const first = here.start();
  const original = await first.ready();
  const draft = { id: "msg_savedDraft", text: "Saved before the agent replies.", message: {} };
  const saved = await request(original, "POST", base + "/delivery?computer=here", draft, headers);
  assert.equal(saved.status, 202, saved.text);
  assert.equal(saved.json.status, "pending");
  assert.equal(saved.json.owner, "here");
  const receiptRoute = "kuvo/data/messages/" + saved.json.operation;
  const pending = await request(original, "GET", receiptRoute, undefined, headers);
  assert.equal(pending.json.operation, saved.json.operation);
  await reached(here.agents, draft.text, "The draft never reached the agent.");
  first.child.kill("SIGKILL");
  await first.exited;

  const next = await here.start().ready();
  const watch = Buffer.from(JSON.stringify({ delivery: receiptRoute + "/events" })).toString("base64url");
  const line = await openLine(next, "?watch=" + watch, undefined, headers);
  t.after(() => line.close());
  let receipt;
  for await (const frame of line.frames()) {
    if (frame.t === "delivery" && frame.d?.status === "committed") { receipt = frame.d; break; }
  }
  assert.ok(receipt, "The delivery receipt did not settle.");
  assert.equal(receipt.operation, saved.json.operation);
  const replay = await request(next, "POST", base + "/delivery", draft, headers);
  assert.equal(replay.status, 200, replay.text);
  assert.deepEqual(replay.json, { message: draft.id, acceptedAt: receipt.acceptedAt, answer: { send: { text: draft.text, quoted: true } } });
  assert.deepEqual(await here.agents.users(next, session), [draft.id]);
  assert.equal(heard(here.agents, draft.text), 1);
});

test("a conversation followed while its computer goes away says so, and stops saying so once it's back", { timeout: 90000 }, async t => {
  const session = "ses_deliveryAwayFollow";
  const route = `kuvo/sessions/${session}/delivery`;
  const two = await pair(t, session, { "Before it went": [words("On it"), "hang"] });
  const first = { id: "msg_beforeAway", text: "Before it went", message: {} };
  assert.equal((await two.primary("POST", `${route}?computer=${two.key}`, first, headers)).status, 202);
  await reached(two.owner.agents, first.text, "The first message never reached the agent.");
  // (Followed while its computer still answers.)
  const line = await openLine(two.listingRecord, `?computer=${two.key}`, `${route}/events`, headers, 80000);
  t.after(() => line.close());
  const frames = line.frames();
  const said = async (wanted, what) => {
    for (;;) {
      const { value, done } = await frames.next();
      assert.equal(done, false, `The feed ended waiting for ${what}.`);
      if (wanted(value?.deliveryLine)) return value;
    }
  };
  await said(text => !text, "the first line");
  await two.stopOwner();
  const draft = { id: "msg_whileAway", text: "Written while away", message: {} };
  assert.equal((await two.primary("POST", `${route}?computer=${two.key}`, draft, headers)).status, 202);
  const unsent = await said(saysNotSent, "the message said not sent");
  assert.equal(unsent.items.find(item => item.id === draft.id)?.deliveryLine, notSent);
  await two.startOwner();
  await said(text => !text, "its computer back");
});

test("taking back a draft waiting for its away computer keeps its recovery copy until the composer acknowledges it", { timeout: 90000 }, async t => {
  const session = "ses_deliveryEdit";
  const route = `kuvo/sessions/${session}/delivery`;
  const two = await pair(t, session, { "Already handed": [words("On it"), "hang"] });
  const first = { id: "msg_handoff", text: "Already handed off", message: {} };
  const sent = await two.primary("POST", `${route}?computer=${two.key}`, first, headers);
  assert.equal(sent.status, 202, sent.text);
  await reached(two.owner.agents, first.text, "The first message never reached the agent.");
  await two.stopOwner();
  const files = [{ name: "notes.txt", uri: "data:text/plain;base64,eA==" }];
  const draft = { id: "msg_waiting", text: "Visible text", quotedText: "Full draft", message: { files } };
  const saved = await two.primary("POST", `${route}?computer=${two.key}`, draft, headers);
  assert.equal(saved.status, 202, saved.text);
  const waiting = await two.primary("GET", `${route}?computer=${two.key}`, undefined, headers);
  assert.deepEqual(waiting.json.items.map(item => item.id), [draft.id]);
  // (Waiting here for its computer, it says where it is and why.)
  const unsent = await until(async () => {
    const snapshot = (await two.primary("GET", `${route}?computer=${two.key}`, undefined, headers)).json;
    return saysNotSent(snapshot?.deliveryLine) && snapshot;
  }, "The waiting draft never said it was not sent yet.", 30000, 200);
  assert.equal(unsent.items.find(item => item.id === draft.id)?.deliveryLine, notSent);
  const editing = `${route}/${draft.id}`;
  const removed = { removed: { id: draft.id, words: draft.quotedText, draft: draft.quotedText, files, receipt: "edit-1" } };
  const takeBack = () => two.primary("DELETE", `${editing}?computer=${two.key}&receipt=edit-1`, undefined, headers);
  const result = await takeBack();
  assert.equal(result.status, 200, result.text);
  assert.deepEqual(result.json, removed);
  await two.restartListing();

  const repeated = await takeBack();
  assert.equal(repeated.status, 200, repeated.text);
  assert.deepEqual(repeated.json, removed);
  const receipt = await two.primary("GET", "kuvo/data/messages/" + saved.json.operation, undefined, headers);
  assert.deepEqual(receipt.json, {
    operation: saved.json.operation, status: "interrupted", owner: two.key, message: "The message was removed.",
  });
  const ack = await two.primary("POST", `${editing}/ack?computer=${two.key}&receipt=edit-1`, undefined, headers);
  assert.equal(ack.status, 200, ack.text);
  assert.deepEqual((await takeBack()).json, { removed: null });
  assert.equal((await two.primary("POST", `${route}?computer=${two.key}`, draft, headers)).status, 409);
  const back = await two.startOwner();
  assert.deepEqual(await two.owner.agents.users(back, session), [first.id]);
  assert.equal(heard(two.owner.agents, draft.text), 0);
});

test("Steer and Send Now changed on drafts waiting for their away computer reach its agent after a restart", { timeout: 90000 }, async t => {
  const session = "ses_deliveryMode";
  const route = `kuvo/sessions/${session}/delivery`;
  const two = await pair(t, session, { "Already delivered": [words("On it"), "hang"] });
  const first = { id: "msg_beforeMode", text: "Already delivered", message: {} };
  assert.equal((await two.primary("POST", `${route}?computer=${two.key}`, first, headers)).status, 202);
  await reached(two.owner.agents, first.text, "The first message never reached the agent.");
  // (Stopped before what it answered was saved, its agent starts over and is told what came before:
  // these words again. That turn ends, so what's sent now goes after it.)
  two.owner.agents.forget(first.text);
  await two.stopOwner();
  const queued = [];
  for (const mode of ["steer", "now"]) {
    const id = "msg_" + mode;
    const draft = { id, text: `Changed to ${mode}`, message: { delivery: "queue" } };
    const saved = await two.primary("POST", `${route}?computer=${two.key}`, draft, headers);
    assert.equal(saved.status, 202, saved.text);
    const edited = await two.primary("POST", `${route}/${id}/${mode}?computer=${two.key}`, undefined, headers);
    assert.equal(edited.status, 200, edited.text);
    queued.push({ id, operation: saved.json.operation });
  }
  await two.restartListing();
  const back = await two.startOwner();
  for (const { operation } of queued) {
    await until(async () => (await two.primary("GET", "kuvo/data/messages/" + operation, undefined, headers)).json?.status === "committed",
      "the changed draft to be accepted", 30000, 150);
  }
  for (const mode of ["steer", "now"]) await reached(two.owner.agents, `Changed to ${mode}`, `The ${mode} draft never reached the agent.`);
  for (const mode of ["steer", "now"]) assert.equal(heard(two.owner.agents, `Changed to ${mode}`), 1, mode);
  // (Send Now can go ahead of a Steer, which waits for the agent's next step.)
  const users = await two.owner.agents.users(back, session);
  assert.deepEqual([users[0], ...users.slice(1).sort()], [first.id, "msg_now", "msg_steer"]);
});

// A client with no rules of its own does what the box offers on a message that waits here, on the
// outbox's own routes; one it takes out never reaches its computer.
test("what's offered on a message waiting for its away computer is done where it waits", { timeout: 90000 }, async t => {
  const session = "ses_deliveryOffers";
  const two = await pair(t, session, { "Already there": [words("On it"), "hang"] });
  const send = sender(two, session);
  await send("msg_there", "Already there");
  await reached(two.owner.agents, "Already there", "The first message never reached the agent.");
  await two.stopOwner();
  const client = thinClient(two.listingRecord);
  for (const id of ["msg_changed", "msg_taken"]) {
    const left = await client.leave(session, two.key, { id, text: `First ${id}`, message: { delivery: "queue" } });
    assert.equal(left.status, 202, left.text);
  }
  const listed = async () => {
    const outbox = await client.outbox(session, two.key);
    assert.equal(outbox.status, 200, outbox.text);
    return draw.queue(outbox.json, true).items;
  };
  const before = await listed();
  assert.deepEqual(before.map(row => [row.id, row.shownIn]), [["msg_changed", "composer"], ["msg_taken", "composer"]]);
  const [changed, taken] = before;
  const offered = (row, id) => row.offered.menu.find(action => action.id === id);
  const act = async (row, action) => {
    const answer = await client.outboxAction(session, two.key, action, row.id);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const opened = await act(changed, offered(changed, "edit"));
  const saved = await client.saveOutboxEdit(session, two.key, opened, "As changed");
  assert.equal(saved.status, 200, saved.text);
  // (Saved again from the revision before: refused, with what to do.)
  const stale = await client.saveOutboxEdit(session, two.key, opened, "Changed twice");
  assert.equal(stale.status, 409, stale.text);
  assert.ok(draw.unsaved(stale)?.length > 0, stale.text);
  await act(changed, changed.offered.go);
  await act(taken, offered(taken, "remove"));
  assert.deepEqual((await listed()).map(row => [row.id, row.words]), [["msg_changed", "As changed"]]);
  // An offer drawn before it was taken out does nothing now.
  assert.equal((await client.outboxAction(session, two.key, taken.offered.go, taken.id)).status, 404);
  const back = await two.startOwner();
  await reached(two.owner.agents, "As changed", "The changed message never reached the agent.");
  assert.equal(heard(two.owner.agents, "As changed"), 1);
  for (const text of ["First msg_changed", "First msg_taken"]) assert.equal(heard(two.owner.agents, text), 0, text);
  assert.deepEqual(await two.owner.agents.users(back, session), ["msg_there", "msg_changed"]);
});

/** The next frame of `frames` that `wanted` picks, within `ms`. */
async function nextFrame(frames, wanted, why, ms = 20000) {
  const deadline = Date.now() + ms;
  for (;;) {
    const left = deadline - Date.now();
    if (left <= 0) throw new Error(why);
    const next = await Promise.race([frames.next(), new Promise(done => setTimeout(() => done({ late: true }), left))]);
    if (next.late) throw new Error(why);
    if (next.done) throw new Error(why + " (the line ended)");
    if (wanted(next.value)) return next.value;
  }
}

// A bot on another computer at work (as between wake-ups all night): what you send it from here
// is taken by its computer at once, the one after it too, and both reach it once it can take them.
test("messages sent from another computer to a conversation at work are taken there at once", { timeout: 90000 }, async t => {
  const session = "ses_busyThere";
  const two = await pair(t, session, { "Keep working": [words("On it"), { until: "turn-go" }, words("Done")] });
  const send = sender(two, session);
  await committed(two, await send("msg_working", "Keep working"), "The first message was never accepted.", 22000);
  await reached(two.owner.agents, "Keep working", "The first message never reached the agent.");
  const between = await send("msg_whileWorking", "While you work");
  const after = await send("msg_afterThat", "And after that");
  // Nothing waits on this computer for the turn: its computer has both within seconds.
  await committed(two, between, "The message for a conversation at work wasn't taken by its computer within seconds.", 5000);
  await committed(two, after, "The message after it waited on this computer behind the first.", 5000);
  two.owner.agents.go("turn-go");
  for (const text of ["While you work", "And after that"]) await reached(two.owner.agents, text, `"${text}" never reached the agent.`);
});

// Start the agent before measuring so the timing is of the cross-computer handoff, not the
// agent's first launch. Every message must reach the owner within one deadline for the burst.
test("four messages to an awake computer are taken there within seconds", { timeout: 90000 }, async t => {
  const session = "ses_awakeBurst";
  const two = await pair(t, session, { "Keep working": [words("On it"), { until: "turn-go" }, words("Done")] });
  const send = sender(two, session);
  await committed(two, await send("msg_working", "Keep working"), "The first message was never accepted.", 22000);
  await reached(two.owner.agents, "Keep working", "The first message never reached the agent.");
  const at = performance.now();
  const operations = [];
  for (let n = 1; n <= 4; n++) operations.push(await send("msg_burst" + n, "Awake burst " + n));
  await committedTogether(two, operations, at, "Not every message in the burst reached the awake computer within seconds.");
  two.owner.agents.go("turn-go");
  for (let n = 1; n <= 4; n++) {
    await reached(two.owner.agents, "Awake burst " + n, "A message accepted there never reached the agent.");
    assert.equal(heard(two.owner.agents, "Awake burst " + n), 1);
  }
  await inOrder(two, session,
    ["msg_working", "msg_burst1", "msg_burst2", "msg_burst3", "msg_burst4"]);
});

// This computer took its conversation's computer for away (it was off the relay a moment, as a
// computer restarting is), and that computer is back within seconds, its bot at work: what waits
// here for it goes as soon as it's heard, not after the try begun while it was out of reach has
// run out its wait, holding up every message waiting here meanwhile.
test("a message for a computer this one took for away goes as soon as that computer is heard again", { timeout: 90000 }, async t => {
  const session = "ses_seemedAway";
  const two = await pair(t, session, { "Keep working": [words("On it"), { until: "turn-go" }, words("Done")] });
  const send = sender(two, session);
  await committed(two, await send("msg_working", "Keep working"), "The first message was never accepted.", 22000);
  await reached(two.owner.agents, "Keep working", "The first message never reached the agent.");
  const { secret } = readJSON(path.join(two.owner.home, "run", "link.json"));
  const address = relayAddress(Buffer.from(secret, "base64url"));
  const reach = path.join(two.listing.home, "run", "peer-reach.json");
  const back = two.relay.disconnect(address);
  let waiting;
  try {
    waiting = await send("msg_whileAway", "Sent while it seemed away");
    await until(() => fs.existsSync(reach) && Object.keys(readJSON(reach)).length > 0,
      "This computer never took its conversation's computer for away.", 20000, 100);
  } finally {
    back();
  }
  await until(() => two.relay.has(address), "The conversation's computer never came back.", 30000, 50);
  await committed(two, waiting, "The message sent while it seemed away waited though its computer was back.", 4000);
  await committed(two, await send("msg_afterBack", "Sent once it was back"), "A message sent once its computer was back waited.", 5000);
  two.owner.agents.go("turn-go");
  for (const text of ["Sent while it seemed away", "Sent once it was back"]) await reached(two.owner.agents, text, `"${text}" never reached the agent.`);
});

// A reachable owner may not have sent a fresh copy of its lists yet. Hold all owner-to-sender
// packets (including replies) after the owner reconnects so only an active delivery retry can
// get the message to its agent. Release the replies once the delivery itself is proven.
test("an earlier unreachable answer does not hold a message for a computer now answering", { timeout: 90000 }, async t => {
  const session = "ses_staleReach";
  const two = await pair(t, session);
  const send = sender(two, session);
  await committed(two, await send("msg_warm", "Warm agent"), "The warm-up message was never accepted.", 22000);
  await reached(two.owner.agents, "Warm agent", "The warm-up message never reached the agent.");
  const owner = addressOf(two.owner.home);
  const listing = addressOf(two.listing.home);
  const stillQuiet = two.relay.intercept(owner, listing, () => true);
  const probes = [];
  const started = performance.now();
  let firstProbe;
  const observe = two.relay.intercept(listing, owner, ({payload}) => {
    if (!payload.length) {
      firstProbe ??= performance.now() - started;
      probes.push({ connected: two.relay.has(owner), bytes: 17 + payload.length });
    }
    return false;
  });
  const back = two.relay.disconnect(owner);
  let operation;
  try {
    operation = await send("msg_staleReach", "After a stale unreachable answer");
    const reach = path.join(two.listing.home, "run", "peer-reach.json");
    await until(() => fs.existsSync(reach) && readJSON(reach)[two.key],
      "The sender never recorded the owner as unreachable.", 20000, 50);
    back();
    await until(() => two.relay.has(owner), "The owner never reconnected.", 30000, 20);
    await until(() => heard(two.owner.agents, "After a stale unreachable answer") === 1,
      "A reachable computer didn't get its message without first sending a reach announcement.", 7000, 50);
  } finally {
    back();
    observe();
    stillQuiet();
  }
  // A probe can race the return. Once the owner is back one empty send
  // suffices even when its replies and announcements are still blocked.
  assert.ok(firstProbe >= 5000, "the relay just reported unreachable, no immediate probe");
  assert.ok(probes.length <= 2);
  assert.deepEqual(probes.filter(p => p.connected), [{connected:true, bytes:17}]);
  await committed(two, operation, "The owner's lost answer did not settle after retry.", 30000);
  assert.equal(heard(two.owner.agents, "After a stale unreachable answer"), 1);
});

// The sender's process, not just the network, sleeps during relay backoff. Brief relay
// connections never count as healthy (60 s), so three drops grow the reconnect delay. Restore
// connectivity while the sender is frozen. Both conversations must receive all their drafts
// within the same few seconds, even with the old reconnect delay still outstanding.
test("all waiting messages in every conversation go when their sending computer resumes", {
  skip: process.platform === "win32" && "Native Windows has no SIGSTOP/SIGCONT.", timeout: 120000,
}, async t => {
  const lanes = ["First", "Second"].map(name => ({ name, session: "ses_resume" + name }));
  const steps = Object.fromEntries(lanes.map(({ name }) =>
    ["Warm " + name + " lane", [words("On it"), { until: "turn-go" }, words("Done")]]));
  const two = await pair(t, lanes.map(lane => lane.session), steps);
  for (const lane of lanes) {
    lane.send = sender(two, lane.session);
    const text = "Warm " + lane.name + " lane";
    await committed(two, await lane.send("msg_working" + lane.name, text), "The warm-up message was never accepted.", 22000);
    await reached(two.owner.agents, text, "The warm-up message never reached the agent.");
  }
  const address = addressOf(two.listing.home);
  for (let n = 0; n < 3; n++) {
    const back = two.relay.disconnect(address);
    try {
      await until(() => !two.relay.has(address), "The relay did not observe the sender's drop.");
    } finally {
      back();
    }
    await until(() => two.relay.has(address), "The sender never reconnected after a brief drop.", 30000, 20);
  }
  const back = two.relay.disconnect(address);
  const operations = [];
  let stopped = false;
  try {
    await until(() => !two.relay.has(address), "The relay did not observe the sender's final drop.");
    for (let n = 1; n <= 2; n++) {
      for (const lane of lanes) {
        operations.push(await lane.send("msg_resume" + lane.name + n, `Resume ${lane.name} lane ${n}`));
      }
    }
    assert.equal(two.relay.has(address), false);
    for (const operation of operations) {
      const receipt = await two.primary("GET", "kuvo/data/messages/" + operation, undefined, headers);
      assert.equal(receipt.json?.status, "pending", receipt.text);
    }
    // Model two seconds asleep, shorter than the reconnect timer we're interrupting.
    process.kill(two.listingRecord.pid, "SIGSTOP");
    stopped = true;
    back();
    await outFor(2000);
  } finally {
    back();
    if (stopped) process.kill(two.listingRecord.pid, "SIGCONT");
  }
  const at = performance.now();
  await committedTogether(two, operations, at, "Not every waiting message went within five seconds of resume.");
  two.owner.agents.go("turn-go");
  for (const lane of lanes) {
    for (let n = 1; n <= 2; n++) {
      const text = `Resume ${lane.name} lane ${n}`;
      await reached(two.owner.agents, text, "A message accepted after resume never reached the agent.");
      assert.equal(heard(two.owner.agents, text), 1);
    }
    await inOrder(two, lane.session,
      ["msg_working" + lane.name, "msg_resume" + lane.name + "1", "msg_resume" + lane.name + "2"]);
  }
});

// The relay's TCP connection can remain open as a computer sleeps. If the box was halfway
// through a handoff when it stopped, the lane must not wait out the old try after resuming.
test("resuming interrupts a stale in-flight handoff and sends its whole queue", {
  skip: process.platform === "win32" && "Native Windows has no SIGSTOP/SIGCONT.", timeout: 90000,
}, async t => {
  const session = "ses_resumeInFlight";
  const two = await pair(t, session, { "Keep working": [words("On it"), { until: "turn-go" }, words("Done")] });
  const send = sender(two, session);
  await committed(two, await send("msg_working", "Keep working"), "The first message was never accepted.", 22000);
  await reached(two.owner.agents, "Keep working", "The first message never reached the agent.");
  const listing = addressOf(two.listing.home);
  const owner = addressOf(two.owner.home);
  let intercepted = 0;
  // Messages leave the WebSocket but cannot reach their owner. The relay itself is still up.
  const restore = two.relay.intercept(listing, owner, () => { intercepted++; return true; });
  const operations = [];
  let stopped = false;
  try {
    for (let n = 1; n <= 4; n++) operations.push(await send("msg_inFlight" + n, "In-flight burst " + n));
    await tryOut(two.listing.home, "msg_inFlight1");
    await until(() => intercepted > 0, "The sender never attempted the intercepted handoff.");
    assert.equal(two.relay.has(listing), true, "The sender's old socket should still be connected.");
    process.kill(two.listingRecord.pid, "SIGSTOP");
    stopped = true;
    restore();
    // Model a brief process suspension, shorter than the interrupted request's timeout.
    await outFor(1500);
  } finally {
    restore();
    if (stopped) process.kill(two.listingRecord.pid, "SIGCONT");
  }
  const at = performance.now();
  await committedTogether(two, operations, at, "The stale handoff still held up messages five seconds after resume.");
  two.owner.agents.go("turn-go");
  for (let n = 1; n <= 4; n++) {
    await reached(two.owner.agents, "In-flight burst " + n, "A message accepted after resume never reached the agent.");
    assert.equal(heard(two.owner.agents, "In-flight burst " + n), 1);
  }
  await inOrder(two, session,
    ["msg_working", "msg_inFlight1", "msg_inFlight2", "msg_inFlight3", "msg_inFlight4"]);
});

// You sent it, then this computer slept (off the relay, as a Mac with its lid closed), and it
// wakes: what waits here goes as soon as it's back on the relay. (A guard: main does this.)
test("a message sent just before this computer slept goes as soon as it wakes", { timeout: 90000 }, async t => {
  const session = "ses_senderSlept";
  const two = await pair(t, session, { "Keep working": [words("On it"), { until: "turn-go" }, words("Done")] });
  const send = sender(two, session);
  await committed(two, await send("msg_working", "Keep working"), "The first message was never accepted.", 22000);
  await reached(two.owner.agents, "Keep working", "The first message never reached the agent.");
  const { secret } = readJSON(path.join(two.listing.home, "run", "link.json"));
  const address = relayAddress(Buffer.from(secret, "base64url"));
  const wake = two.relay.disconnect(address);
  let waiting;
  try {
    waiting = await send("msg_beforeSleep", "Sent as the lid closed");
    // Keep the relay offline long enough for a send attempt to miss it before we time recovery.
    await new Promise(done => setTimeout(done, 2000));
  } finally {
    wake();
  }
  await until(() => two.relay.has(address), "This computer never came back on the relay.", 30000, 50);
  await committed(two, waiting, "The message waited after this computer woke.", 4000);
  two.owner.agents.go("turn-go");
  await reached(two.owner.agents, "Sent as the lid closed", "The message never reached the agent.");
});

test("a big file goes to another computer once, on from where its connection dropped or this computer stopped", { timeout: 180000 }, async t => {
  const session = "ses_bigFile";
  const two = await pair(t, session);
  const size = 50 * 1024 * 1024;
  const bytes = randomBytes(size);
  const given = path.join(two.listing.home, "big.bin");
  fs.writeFileSync(given, bytes);
  const [from, to] = [addressOf(two.listing.home), addressOf(two.owner.home)];
  let carried = 0;
  const restore = two.relay.intercept(from, to, ({ payload }) => { carried += payload.length; return false; });
  t.after(restore);
  const outgoing = path.join(two.listing.home, "run/owned-data/outgoing");
  const draft = { id: "msg_bigFile", text: "Read the big file", message: { files: [{ uri: pathToFileURL(given).href, name: "big.bin" }] } };
  const saved = await two.primary("POST", `kuvo/sessions/${session}/delivery?computer=${two.key}`, draft, headers);
  assert.equal(saved.status, 202, saved.text);
  // (It has its own copy from here on: yours may change or go.)
  fs.rmSync(given);

  await until(() => carried > size / 4, "The file never started on its way.", 60000, 5);
  const wake = two.relay.disconnect(from);
  await outFor(1000);
  wake();
  await until(() => carried > size / 2, "The file didn't go on after the connection dropped.", 60000, 5);
  await two.restartListing();
  await committed(two, saved.json.operation, "The message never went after this computer started again.", 90000);
  t.diagnostic(`${size} bytes of file, ${carried} bytes over the relay`);
  assert.ok(carried < size * 1.6, `the relay carried ${carried} bytes for a file of ${size}`);

  await reached(two.owner.agents, draft.text, "The message never reached the agent.");
  const kept = fs.readdirSync(path.join(two.owner.home, "attachments", session), { recursive: true, withFileTypes: true }).filter(entry => entry.isFile());
  assert.deepEqual(kept.map(entry => entry.name), ["big.bin"]);
  assert.ok(fs.readFileSync(path.join(kept[0].parentPath, "big.bin")).equals(bytes), "the file came whole");
  await until(() => !fs.existsSync(outgoing) || fs.readdirSync(outgoing).length === 0, "The copy kept for the other computer stayed.");
});

test("a file waiting for another computer comes back with its message, and one over 50 MB isn't taken", { timeout: 90000 }, async t => {
  const session = "ses_fileWaits";
  const two = await pair(t, session);
  await two.stopOwner();
  const route = `kuvo/sessions/${session}/delivery`;
  const at = path.join(two.listing.home, "notes.bin");
  const bytes = randomBytes(6 * 1024 * 1024);
  fs.writeFileSync(at, bytes);
  const draft = { id: "msg_fileWaits", text: "With my notes", message: { files: [{ uri: pathToFileURL(at).href, name: "notes.bin" }] } };
  const saved = await two.primary("POST", `${route}?computer=${two.key}`, draft, headers);
  assert.equal(saved.status, 202, saved.text);
  fs.rmSync(at);
  const waiting = await until(async () => (await two.primary("GET", `${route}?computer=${two.key}`, undefined, headers)).json?.items?.find(item => item.id === draft.id),
    "The message isn't listed while it waits.");
  assert.deepEqual(waiting.files, ["notes.bin"]);
  // (Where it's kept here means nothing on the conversation's computer.)
  assert.equal(waiting.attached, undefined);
  assert.equal(waiting.attachments[0].uri, null);
  assert.equal(waiting.attachments[0].size, bytes.length);
  const back = await until(async () => {
    const answer = await two.primary("DELETE", `${route}/${draft.id}?computer=${two.key}`, undefined, headers);
    return answer.status === 200 && answer.json.removed;
  }, "The waiting message couldn't be taken back.", 40000, 500);
  assert.ok(Buffer.from(back.files[0].uri.split(",")[1], "base64").equals(bytes), "the file comes back with it");
  assert.deepEqual(fs.readdirSync(path.join(two.listing.home, "run/owned-data/outgoing")), []);

  const given = path.join(two.listing.home, "small.bin");
  fs.writeFileSync(given, "small");
  fs.writeFileSync(at, "");
  fs.truncateSync(at, 50 * 1024 * 1024 + 1);
  const refused = await two.primary("POST", `${route}?computer=${two.key}`, { id: "msg_tooBig", text: draft.text, message: { files: [{ uri: pathToFileURL(given).href, name: "small.bin" }, ...draft.message.files] } }, headers);
  assert.equal(refused.status, 400, refused.text);
  assert.match(refused.text, /“notes.bin” is over 50 MB/);
  assert.deepEqual(fs.readdirSync(path.join(two.listing.home, "run/owned-data/outgoing")), []);
});

test("a message queued for a conversation on another computer stays in the queue its client follows until the agent has it", { timeout: 90000 }, async t => {
  const session = "ses_queuedThere";
  const route = `kuvo/sessions/${session}/delivery`;
  const two = await pair(t, session, { "Keep working": [words("On it"), { until: "turn-go" }, words("Done")] });
  const first = { id: "msg_working", text: "Keep working", message: {} };
  assert.equal((await two.primary("POST", `${route}?computer=${two.key}`, first, headers)).status, 202);
  await reached(two.owner.agents, first.text, "The first message never reached the agent.");
  const queued = { id: "msg_afterRun", text: "After this run", message: { delivery: "queue" } };
  const saved = await two.primary("POST", `${route}?computer=${two.key}`, queued, headers);
  assert.equal(saved.status, 202, saved.text);
  await until(async () => (await two.primary("GET", "kuvo/data/messages/" + saved.json.operation, undefined, headers)).json?.status === "committed",
    "The queued draft was never accepted by its computer.", 22000, 150);
  // Its computer has it, waiting for the run: the queue a client opening the conversation now
  // follows lists it, for after the run.
  const line = await openLine(two.listingRecord, `?computer=${two.key}`, `${route}/events`, headers, 60000);
  const frames = line.frames();
  try {
    const waiting = await nextFrame(frames, frame => frame.items?.some(item => item.id === queued.id),
      "The queue its client follows doesn't list the message waiting on its computer.");
    assert.equal(waiting.items.find(item => item.id === queued.id).delivery, "queue");
    assert.equal(heard(two.owner.agents, queued.text), 0, "it waits for the run");
    // The run ends: the agent has it, and the queue no longer lists it.
    two.owner.agents.go("turn-go");
    await reached(two.owner.agents, queued.text, "The queued message never reached the agent after the run.");
    await nextFrame(frames, frame => Array.isArray(frame.items) && !frame.items.some(item => item.id === queued.id),
      "The queue still listed the message the agent had.");
    // Written on another of the person's computers, it's theirs all the same.
    const owner = two.owner.connect(two.ownerRecord);
    const row = await until(async () => (await owner("GET", `kuvo/agents/api/session/${session}/message?limit=20&order=desc`, undefined, headers))
      .json?.data?.find(row => row.id === queued.id), "The message isn't in its conversation.");
    assert.equal(row.metadata.kuvo.person, true);
  } finally {
    line.close();
  }
});

/**
 * A listing computer and the computers `conversations` are on (`{ name: { session, steps, env } }`), each
 * joined to its setup as a computer joins, each conversation on its own computer's agent. Each
 * owner can be frozen (as a Mac asleep with its connection still open: the relay hands it what
 * comes, and nothing answers) and woken.
 */
async function fleet(t, conversations, { presenceEvents = false } = {}) {
  const { computer, leases, relay } = await bench(t, { agents: true, presenceEvents });
  const listing = await computer("Listing");
  const listingRecord = await listing.start().ready();
  const primary = listing.connect(listingRecord);
  const setup = await primary("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const owners = {};
  for (const [name, { session, steps, env }] of Object.entries(conversations)) {
    const invitation = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
    assert.equal(invitation.status, 201, invitation.text);
    await until(() => leases.leaseFor(setup.json.setup), "The listing computer did not claim its setup.");
    const owner = await computer(name, undefined, () => env ?? {});
    const joined = await owner.join(invitation.json.code);
    assert.equal(joined.code, 0, joined.log);
    owner.agents.seed(session, { directory: owner.home });
    for (const [text, script] of Object.entries(steps ?? {})) owner.agents.script(text, script);
    const box = owner.start();
    const record = await box.ready();
    const membership = await owner.connect(record)("GET", "kuvo/setup");
    assert.equal(membership.status, 200, membership.text);
    const key = membership.json.you.key;
    await until(async () => {
      const scope = await primary("GET", `kuvo/sessions/${session}/submissions?scope=1`, undefined, headers);
      return scope.json?.currentOwner === key && scope.json.canSubmit;
    }, `The listing computer did not learn ${name}'s conversation.`, 30000, 50);
    let frozen = false;
    const wake = () => { if (frozen) process.kill(box.child.pid, "SIGCONT"); frozen = false; };
    t.after(wake);
    owners[name] = {
      ...owner, key, session, record, primary,
      route: `kuvo/sessions/${session}/delivery`,
      send: sender({ primary, key }, session),
      freeze() { process.kill(box.child.pid, "SIGSTOP"); frozen = true; },
      wake,
    };
  }
  return { primary, listingRecord, owners, listingKey: setup.json.you.key, listingHome: listing.home, relay };
}

/** Where a computer at `home` is on the relay. */
const addressOf = home => relayAddress(Buffer.from(readJSON(path.join(home, "run", "link.json")).secret, "base64url"));

/** The listing computer's outbox record of message `id`, while it waits there. */
function waitingHere(listingHome, id) {
  const outbox = path.join(listingHome, "run", "owned-data", "outbox");
  if (!fs.existsSync(outbox)) return undefined;
  return fs.readdirSync(outbox).map(name => { try { return readJSON(path.join(outbox, name)); } catch { return undefined; } })
    .find(saved => saved?.queuedDelivery?.body?.id === id);
}

/** Waits for message `id`'s try to its computer to be out (it's kept as tried as it goes). */
const tryOut = (listingHome, id) => until(() => waitingHere(listingHome, id)?.tried === true,
  "The message was never tried on its computer.", 20000, 20);

/** The listing computer's answer while its message may be on its computer, which hasn't said. */
const waitingForIt = /^Waiting for \S.* to answer before this can change\.$/;

const outFor = ms => new Promise(done => setTimeout(done, ms));

// One computer asleep (its Mac's lid closed, the relay still holding its connection): what you
// send from here to a conversation on another computer goes at once, not after the asleep one's
// try has waited out its answer. Each one's computer keeps where the message waited.
test("a computer that's asleep holds up no message for another computer's conversation", { timeout: 120000 }, async t => {
  const { primary, owners: { Asleep, Awake }, listingKey } = await fleet(t, {
    Asleep: { session: "ses_asleepThere" },
    Awake: { session: "ses_awakeThere" },
  });
  Asleep.freeze();
  let waiting;
  try {
    waiting = await Asleep.send("msg_forAsleep", "For the one asleep");
    const other = await Awake.send("msg_forAwake", "For the one awake");
    await committed({ primary }, other, "A message for a computer that answers waited behind one for a computer asleep.", 5000);
  } finally {
    Asleep.wake();
  }
  await reached(Awake.agents, "For the one awake", "The message never reached the awake computer's agent.");
  await committed({ primary }, waiting, "The message for the computer that slept never went once it woke.", 30000);
  await reached(Asleep.agents, "For the one asleep", "The message never reached the woken computer's agent.");
  // Where it waited: which computer it came from, saved there when, and when it came here.
  const kept = receipts(Awake.home, "draft").map(row => row.answer).find(answer => answer?.outcome.message === "msg_forAwake");
  assert.ok(kept, "The awake computer kept no receipt of the message.");
  assert.equal(kept.from?.computer, listingKey, "Its receipt doesn't say which computer it came from.");
  assert.ok(kept.from.savedAt > 0 && kept.from.savedAt <= kept.from.arrivedAt, JSON.stringify(kept.from));
});

/** Takes message `id` back from the listing computer, or edits it, as the app does. */
const changing = (primary, Owner, change, id) => () => change === "take back"
  ? primary("DELETE", `${Owner.route}/${id}?computer=${Owner.key}&receipt=race-1`, undefined, headers, 30000)
  : primary("POST", `${Owner.route}/${id}/edit?computer=${Owner.key}`, { words: "Changed while it went", revision: 0 }, headers, 30000);

/** Asked again, as the app does, while it's busy: the first answer that isn't. */
async function settled(ask, first, why) {
  let answer = first;
  await until(async () => {
    if (answer.status !== 409 || answer.json?.busy !== true) return true;
    answer = await ask();
  }, why, 40000, 200);
  return answer;
}

/** What the agent heard, once a message after the race reached it (all before it was handled). */
async function heardAfter(Owner) {
  await Owner.send("msg_afterRace", "After the race");
  await reached(Owner.agents, "After the race", "The message after the race never reached the agent.");
  return { old: heard(Owner.agents, "As first written"), changed: heard(Owner.agents, "Changed while it went") };
}

// Taken back or edited while its try to a computer asleep is out, that computer waking meanwhile:
// the change waits for the try's answer, the message arrived, so it's its computer's now, and the
// listing computer says it isn't waiting here (the app then asks that computer's queue).
for (const change of ["take back", "edit"]) {
  test(`${change === "take back" ? "taking back" : "editing"} a message while it's on its way to a computer asleep waits for it, and it's that computer's`, { timeout: 120000 }, async t => {
    const { primary, listingHome, owners: { Owner } } = await fleet(t, { Owner: { session: "ses_racingThere" } });
    const ask = changing(primary, Owner, change, "msg_racing");
    Owner.freeze();
    let answer;
    try {
      await Owner.send("msg_racing", "As first written");
      await tryOut(listingHome, "msg_racing");
      const asked = ask();
      await outFor(500);
      Owner.wake();
      answer = await asked;
    } finally {
      Owner.wake();
    }
    assert.equal(answer.status, 404, `The ${change} wasn't left to its computer: ${answer.text}`);
    assert.deepEqual(await heardAfter(Owner), { old: 1, changed: 0 });
  });
}

// Its try waited out its answer while that computer slept: the message may be there, and only
// that computer can say, once it's back. Until then the listing computer says it waits for it.
test("taking back a message whose try a computer asleep never answered waits for that computer", { timeout: 120000 }, async t => {
  const { primary, listingHome, owners: { Owner } } = await fleet(t, { Owner: { session: "ses_racingThere" } });
  const ask = changing(primary, Owner, "take back", "msg_racing");
  Owner.freeze();
  let first;
  try {
    await Owner.send("msg_racing", "As first written");
    await tryOut(listingHome, "msg_racing");
    // (Its try's wait for an answer is 12 s.)
    await outFor(13500);
    const snapshot = await primary("GET", `${Owner.route}?computer=${Owner.key}`, undefined, headers);
    const unconfirmed = "Waiting for Owner to confirm delivery";
    assert.equal(snapshot.status, 200, snapshot.text);
    assert.equal(snapshot.json.deliveryLine, unconfirmed);
    assert.equal(snapshot.json.items.find(item => item.id === "msg_racing")?.deliveryLine, unconfirmed);
    // A second message, not tried yet, must not be confused with the one whose answer was lost.
    await Owner.send("msg_stillHere", "Still waiting here");
    const mixed = await primary("GET", `${Owner.route}?computer=${Owner.key}`, undefined, headers);
    assert.equal(mixed.status, 200, mixed.text);
    assert.equal(mixed.json.deliveryLine, notSent);
    assert.deepEqual(mixed.json.items.map(item => [item.id, item.deliveryLine]),
      [["msg_racing", unconfirmed], ["msg_stillHere", notSent]]);
    first = await ask();
  } finally {
    Owner.wake();
  }
  assert.equal(first.status, 409, first.text);
  assert.equal(first.json.busy, true, first.text);
  assert.match(first.json.message, waitingForIt);
  const answer = await settled(ask, first, "The take back stayed busy once its computer was back.");
  assert.equal(answer.status, 404, `Taken back here though its computer had it: ${answer.text}`);
  assert.deepEqual(await heardAfter(Owner), { old: 1, changed: 0 });
});

// The message reached its computer's agent, and that computer went off the relay before its answer
// got back (the relay says it's gone): the try failed after it went, so the message may be there.
// An edit isn't made here (the agent has the words first written); it waits for that computer,
// which settles it once it's back (#5271).
test("a message whose computer went away after taking it, before it answered, isn't edited here", { timeout: 120000 }, async t => {
  const { primary, listingHome, relay, owners: { Owner } } = await fleet(t, { Owner: { session: "ses_wentAway" } }, { presenceEvents: true });
  const ask = changing(primary, Owner, "edit", "msg_racing");
  const owner = addressOf(Owner.home);
  // (Its answers never get back.)
  const deaf = relay.intercept(owner, addressOf(listingHome), () => true);
  let back = () => {};
  let first;
  try {
    const sent = Date.now();
    await Owner.send("msg_racing", "As first written");
    await reached(Owner.agents, "As first written", "The message never reached the agent.");
    back = relay.disconnect(owner);
    first = await ask();
    // (Settled by the relay's word that it's gone, not by the try's 12 s wait for an answer.)
    assert.ok(Date.now() - sent < 10000, `The try waited out its answer: ${Date.now() - sent} ms`);
  } finally {
    deaf();
    back();
  }
  assert.equal(first.status, 409, `Edited here though its computer had it: ${first.text}`);
  assert.equal(first.json.busy, true, first.text);
  assert.match(first.json.message, waitingForIt);
  await until(() => relay.has(owner), "Its computer never came back on the relay.", 30000, 50);
  const answer = await settled(ask, first, "The edit stayed busy once its computer was back.");
  assert.equal(answer.status, 404, `Edited here though its computer had it: ${answer.text}`);
  assert.deepEqual(await heardAfter(Owner), { old: 1, changed: 0 });
});

test("a draft's pasted parts reach its conversation on another computer, past what it replies to", {
  timeout: 90000,
}, async t => {
  const session = "ses_pastedThere";
  const two = await pair(t, session);
  // (Pasted from a terminal, it ends in a newline; the quote ahead of it writes what was typed trimmed.)
  const text = "Here's the log:\n\nline 1\nline 2\nline 3\n";
  const quotedText = "> Could you paste what it logged?\n\n" + text.trim();
  const draft = { id: "msg_pastedThere", text, quotedText, message: { pasted: [{ start: 17, end: text.length }] } };
  const saved = await two.primary("POST", `kuvo/sessions/${session}/delivery?computer=${two.key}`, draft, headers);
  assert.equal(saved.status, 202, saved.text);
  await committed(two, saved.json.operation, "The draft with a paste was never taken there.", 22000);
  let row;
  await until(async () => (row = (await two.owner.agents.rows(two.ownerRecord, session)).find(each => each.id === draft.id)),
    "The draft with a paste never reached its conversation.", 20000, 100);
  const by = quotedText.length - text.trim().length;
  assert.deepEqual(row.metadata.kuvo.parts, { words: quotedText, pasted: [{ start: 17 + by, end: quotedText.length }] });
});

// A message from this computer to a conversation on another: when that computer says it's delivered
// (`session.inbox.delivered`), whoever hears it finds it in the conversation and gone from the
// queue (#5236; the order itself is proven where it's made, in kuvo_agents' inbox tests).
test("a message from another computer, said delivered, is in its conversation and out of its queue", { timeout: 120000 }, async t => {
  const { owners: { Owner } } = await fleet(t, { Owner: { session: "ses_saidDelivered" } });
  const watch = Buffer.from(JSON.stringify({ agents: "kuvo/agents/api/event" })).toString("base64url");
  const line = await openLine(Owner.record, "?watch=" + watch, "kuvo/line", {}, 100000);
  t.after(() => line.close());
  const frames = line.frames();
  await nextFrame(frames, frame => frame?.t === "agents" && frame.d?.type === "server.connected", "The agents' feed never opened.");
  await Owner.send("msg_saidDelivered", "Said delivered");
  await nextFrame(frames, frame => frame?.t === "agents" && frame.d?.type === "session.inbox.delivered"
    && frame.d.data?.inboxID === "msg_saidDelivered", "The message was never said delivered.", 30000);
  // (Read as a listener would, the moment it's told.)
  const [users, queue] = await Promise.all([
    Owner.agents.users(Owner.record, Owner.session),
    request(Owner.record, "GET", `kuvo/sessions/${Owner.session}/queue?items=1`, undefined, headers),
  ]);
  assert.ok(users.includes("msg_saidDelivered"), "Said delivered, it isn't in its conversation.");
  assert.equal(queue.status, 200, queue.text);
  assert.ok(!(queue.json.items ?? []).some(item => item.id === "msg_saidDelivered"), "Said delivered, it's still in the queue.");
});

// The conversation's computer hears none of its agents' events (as a listener that fell behind, or
// a feed that did): a message sent there from here still goes, and the queue this computer's client
// follows still shows it waiting for the run and then gone once the agent has it.
test("a message queued for a computer whose box hears none of its agents' events still leaves its queue", { timeout: 120000 }, async t => {
  const { primary, listingRecord, owners: { Owner } } = await fleet(t, {
    Owner: { session: "ses_unheardThere", env: { KUVO_TEST_AGENT_EVENTS_UNHEARD: "1" },
      steps: { "Keep working": [words("On it"), { until: "turn-go" }, words("Done")] } },
  });
  await committed({ primary }, await Owner.send("msg_working", "Keep working"), "The first message was never accepted.", 22000);
  await reached(Owner.agents, "Keep working", "The first message never reached the agent.");
  const queued = { id: "msg_afterUnheard", text: "After this unheard run", message: { delivery: "queue" } };
  const saved = await primary("POST", `${Owner.route}?computer=${Owner.key}`, queued, headers);
  assert.equal(saved.status, 202, saved.text);
  await committed({ primary }, saved.json.operation, "The queued message was never accepted by its computer.", 22000);
  const follow = await openLine(listingRecord, `?computer=${Owner.key}`, `${Owner.route}/events`, headers, 60000);
  const frames = follow.frames();
  try {
    await nextFrame(frames, frame => frame.items?.some(item => item.id === queued.id), "The queue never listed the message waiting on its computer.");
    Owner.agents.go("turn-go");
    await reached(Owner.agents, queued.text, "The queued message never reached the agent after the run.");
    await nextFrame(frames, frame => Array.isArray(frame.items) && !frame.items.some(item => item.id === queued.id),
      "The queue still listed the message the agent had.");
  } finally {
    follow.close();
  }
});
