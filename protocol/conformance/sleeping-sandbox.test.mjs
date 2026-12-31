// Two real residents, moves, project service and authenticated peer mail. Only the
// provider, account, relay and coding agents stand in. Nothing invokes a real agent.
import assert from "node:assert/strict";
import fs from "node:fs";
import { createInterface } from "node:readline";
import { used } from "./usage-fixture.mjs";
import path from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { openLine, readJSON, relayAddress, until } from "./adapter.mjs";
import { providers } from "./acp.mjs";
import { createHash } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import { messagesFile } from "./done-store.mjs";
import { bench, installBotWords, namedBeta } from "./bench.mjs";
import { rentedSandbox } from "./rented-sandbox.mjs";
import { setWakes, wakesOf } from "./wakes.mjs";

const app = { "x-kuvo-from": "app" };
const write = (file, value) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, value);
};

async function pair(t, seed, drain = false, guestBinary) {
  const sandbox = await rentedSandbox(t);
  const { computer, leases, relay } = await bench(t, { agents: true, handover: true, presenceEvents: true });
  const desk = await computer("Desk", undefined, () => sandbox.mainEnv);
  const guest = await computer("Guest", guestBinary, () => sandbox.guestEnv, { canonical: true });
  const traffic = [];
  const start = async box => {
    const env = drain ? { KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_RELAY_TRAFFIC: "1",
      ...(box === guest && { KUVO_TEST_RENTAL_IDLE_MS: "20000" }) } : {};
    box.process = box.start(undefined, env);
    if (drain) createInterface({ input: box.process.child.stderr }).on("line", line => {
      if (/^relay-frame seat(?:Part)?\.insights /.test(line))
        traffic.push([box === guest ? "guest" : "desk", Number(line.split(" ").at(-1))]);
    });
    box.listener = await box.process.ready();
    const ask = box.connect(box.listener);
    box.ask = (method, route, body) => ask(method, route, body, app, 120000);
    box.key = (await ask("GET", "kuvo/setup")).json.you.key;
    return ask;
  };
  await seed(desk, guest);
  await sandbox.rent(await start(desk));
  const joined = await guest.command(["install", "--rental-join"]);
  assert.equal(joined.code, 0, joined.log);
  sandbox.service.ready(sandbox.rental.key);
  const plan = async asleep => {
    sandbox.service.setSleeping(asleep);
    assert.equal((await desk.ask("GET", "kuvo/account/subscriptions")).status, 200);
  };
  const row = async () => (await desk.ask("GET", "kuvo/computers")).json.computers.find(r => r.key === guest.key);
  const resume = async () => {
    await plan(false);
    await start(guest);
    await until(async () => (await row())?.reach === "connected", "Guest never connected", 45000);
  };
  await resume();
  const putOnStandby = async () => {
    await guest.process.stop();
    await plan(true);
    await until(async () => (await row())?.sandbox?.standby, "Guest never reached standby", 45000);
  };
  const connect = () => desk.ask("POST", "kuvo/computers/" + guest.key + "/connect?wait=work", {});
  // Wait for demand before resuming. No clock-dependent overlap is needed.
  const waking = async (action, limit = 10000, whileAsleep) => {
    leases.nextWakeWindow();
    const before = leases.wakes;
    leases.acceptWakes = true;
    const answer = action();
    await until(() => leases.wakes > before, "No wake requested", limit);
    if (whileAsleep) await whileAsleep();
    await resume();
    const result = await answer;
    assert.equal(leases.wakes, before + 1);
    return result;
  };
  return { desk, guest, leases, relay, putOnStandby, connect, waking, resume, traffic, rental: sandbox.rental, start };
}

async function tool(desk, name, args = {}) {
  const answer = await desk.ask("POST", "kuvo/agent-tools", { name, arguments: args, session: "ses_lead" });
  assert.equal(answer.status, 200, answer.text);
  assert.equal(answer.json.isError, false, answer.text);
  return answer.json;
}

function seedBot(box, id) {
  const folder = path.join(box.home, "bots", id), directory = path.join(folder, "workspace");
  const session = "ses_" + id.replaceAll("_", "");
  installBotWords(box);
  write(path.join(folder, "bot.json"), JSON.stringify({
    kuvo: 1, id, name: "Reporter", model: { providerID: providers.agy, id: "acp-test" }, created: "2026-10-22T08:00:00Z",
  }));
  for (const [name, value] of [["directory", directory], ["session", session], ["via", "bridge"], ["MEMORY.md", "Remember"]])
    write(path.join(folder, name), value);
  fs.mkdirSync(directory, { recursive: true });
  box.agents.seed(session, { directory, title: "Reporter", metadata: { kuvo: { bot: id } } });
}

async function disconnectSender(t, relay, desk) {
  const address = relayAddress(Buffer.from(readJSON(path.join(desk.home, "run/link.json")).secret, "base64url"));
  const reconnect = relay.disconnect(address);
  t.after(reconnect);
  await until(async () => {
    const read = await desk.ask("POST", "kuvo/agent-tools", {
      session: "ses_lead", name: "read_conversation", arguments: { of: "ses_docs" },
    });
    return read.json?.text?.includes("connected to the relay");
  }, "The sender never saw its relay disconnect", 20000);
  return reconnect;
}

async function sleepingDocs(t) {
  const pairOfBoxes = await pair(t, (desk, guest) => {
    desk.agents.seed("ses_lead", { title: "Lead" });
    guest.agents.seed("ses_docs", { title: "Docs", updated: Date.now() });
  });
  await until(async () => (await tool(pairOfBoxes.desk, "list_agents")).text.includes("address: ses_docs"),
    "The guest never announced Docs", 30000, 100);
  await pairOfBoxes.putOnStandby();
  return pairOfBoxes;
}

const oldDeleteOwner = namedBeta("KUVO_CONFORMANCE_OLD_DELETE_OWNER", { debug: true });
for (const old of [false, true]) test("menu delete wakes " + (old ? "an older owner without seen" : "the owner and rechecks work"),
  { timeout: 120000, skip: old && oldDeleteOwner.skip }, async t => {
    const { desk, guest, putOnStandby, waking, connect, leases } = await pair(t, (_, box) => {
      const now = Date.now();
      if (!old) for (let i = 1; i < 2000; i++) {
        box.agents.seed("ses_history" + i, { title: "Project notes " + i, updated: now - i });
      }
      box.agents.seed("ses_docs", { title: "Docs", updated: now, messages: Array.from({ length: 1000 }, (_, i) => ({
        type: "assistant", id: "msg_step" + i, model: { providerID: providers.agy, id: "acp-test" },
        time: { created: now - 100000 + i, completed: now - 99999 + i }, content: [],
      })) });
    }, false, old ? await oldDeleteOwner.load() : undefined);
    await waitForSessionList(desk, rows => rows.ses_docs?.title === "Docs");
    await putOnStandby();
    const route = "kuvo/sessions/ses_docs";
    const preview = await desk.ask("GET", route + "/actions?from=" + guest.key);
    assert.equal(preview.status, 200, preview.text);
    assert.equal(leases.wakes, 0);
    assert.equal((await waking(connect)).status, 202);
    const menu = async () => (await guest.ask("GET", route + "/actions")).json.seen;
    const remove = seen => guest.ask("DELETE", route, seen ? { seen } : undefined);
    const live = await menu();
    assert.equal(!!live, !old);
    if (!old) {
      assert.deepEqual(live, preview.json.seen);
      const bytes = Buffer.byteLength(JSON.stringify({ seen: live }));
      t.diagnostic(`Menu delete body with 2,000 sessions and 1,000 earlier messages takes ${bytes} bytes`);
      assert.ok(bytes < 256);
      assert.equal((await guest.ask("POST", route + "/rename", { title: "On guest" })).status, 200);
      assert.equal((await remove(live)).status, 409);
      assert.equal((await guest.ask("POST", route + "/stop", {})).status, 200);
      assert.equal((await guest.ask("POST", route + "/send", { id: "msg_later", words: "Later", delivery: "queue" })).status, 200);
      const queued = await menu();
      assert.equal(queued.waiting, 1);
      const queuedBytes = Buffer.byteLength(JSON.stringify({ seen: queued }));
      t.diagnostic(`With a waiting message the Delete body takes ${queuedBytes} bytes`);
      assert.ok(queuedBytes < 256);
    }
    assert.equal((await remove(await menu())).status, 200);
    assert.equal(leases.wakes, 1);
  });

async function sendDraft(desk, guest, id, text, message = {}) {
  const sent = await desk.ask("POST", "kuvo/sessions/ses_docs/delivery?computer=" + guest.key, { id, text, message: { words: "", delivery: "steer", ...message } });
  assert.equal(sent.status, 202, sent.text.slice(0, 400));
  return sent.json.operation;
}

async function committed(desk, operations) {
  for (const id of operations) await until(async () =>
    (await desk.ask("GET", "kuvo/data/messages/" + id)).json?.status === "committed",
    "Guest never accepted " + id, 60000, 100);
}

test("a held draft cannot start its owner while the sender cannot hear a reply", { timeout: 120000 }, async t => {
  const { desk, guest, leases, relay, waking } = await sleepingDocs(t);
  const reconnect = await disconnectSender(t, relay, desk);
  const operation = await sendDraft(desk, guest, "msg_shortOffline", "A short message");
  // Cover a five-second draft retry with the sender still disconnected.
  await delay(6000);
  assert.equal(leases.wakes, 0);
  await waking(reconnect, 30000);
  await committed(desk, [operation]);
  assert.equal(leases.wakes, 1);
});

test("a sender that missed the decision recovers it without a second start", { timeout: 150000 }, async t => {
  const { desk, guest, leases, relay, start } = await sleepingDocs(t);
  leases.acceptWakes = true;
  const operation = await sendDraft(desk, guest, "msg_taken", "Taken while disconnected");
  await until(() => leases.holds === 1, "No hold", 15000);
  const reconnect = await disconnectSender(t, relay, desk);
  await desk.process.stop();
  leases.loseFirstAck();
  await start(guest);
  await until(() => leases.taken, "The guest never acknowledged custody", 35000);
  await guest.process.stop();
  leases.nextWakeWindow();
  reconnect();
  await start(desk);
  await committed(desk, [operation]);
  assert.equal(leases.wakes, 1);
  assert.equal(leases.holds, 1);
  assert.equal(leases.receiptRequests, 1);
  assert.ok(leases.acks[0]);
  assert.deepEqual(leases.acks, [leases.acks[0], leases.acks[0]]);
});

test("an older relay costs one extra start after expiry and delivers the draft once", { timeout: 150000 }, async t => {
  const { desk, guest, leases, start, waking } = await sleepingDocs(t);
  leases.withoutReceipts();
  leases.acceptWakes = true;
  const id = "msg_missed";
  const operation = await sendDraft(desk, guest, id, "Only once");
  await until(() => leases.holds === 1, "No hold", 15000);
  await desk.process.stop();
  await start(guest);
  const users = () => guest.agents.users(guest.listener, "ses_docs");
  await until(async () => leases.taken && (await users()).length, "The guest never took the draft", 30000);
  await guest.process.stop();
  leases.expireHolds();
  shiftReservation(desk, guest, -301000);
  await waking(() => start(desk), 30000);
  await committed(desk, [operation]);
  assert.equal(leases.receiptRequests, 1);
  assert.equal(leases.wakes, 2);
  assert.deepEqual(await users(), [id]);
});

test("a sender restart recovers every held draft by ID before adding a new one", { timeout: 120000 }, async t => {
  const { desk, guest, leases, start, resume } = await sleepingDocs(t);
  leases.acceptWakes = true;
  const operations = [];
  for (const id of ["first", "second", "third"]) {
    operations.push(await sendDraft(desk, guest, "msg_" + id, id.repeat(2000)));
    await until(() => leases.holds === operations.length, "Missing hold for " + id, 15000);
  }
  await desk.process.stop();
  await start(desk);
  await until(() => leases.receiptRequests > 0, "No check of the held queue", 30000);
  operations.push(await sendDraft(desk, guest, "msg_fourth", "One more"));
  await until(() => new Set(leases.holdReceipts.map(r => r.key)).size === 4, "The new draft did not join the queue", 30000);
  assert.equal(leases.holds, 4, "A draft behind the first one was uploaded again");
  await resume();
  await committed(desk, operations);
  assert.equal(leases.holds, 4);
});

test("a lost letter receipt after a day is checked without rejection or redelivery", { timeout: 150000 }, async t => {
  const { desk, guest, relay, leases, start, resume, putOnStandby } = await sleepingDocs(t);
  const reconnect = await disconnectSender(t, relay, desk);
  const text = "Once even with a lost receipt";
  await tool(desk, "send_message", { to: "ses_docs", text });
  const folder = path.join(desk.home, "run/outbox/sending");
  const file = fs.readdirSync(folder).find(name => name.endsWith(".json") && readJSON(path.join(folder, name)).text === text);
  const pending = path.join(folder, file), done = pending.replace(/\.json$/, ".done");
  const original = readJSON(pending);
  const loseReceipt = async () => {
    await desk.process.stop();
    fs.unlinkSync(done);
    write(pending, JSON.stringify({ ...original, sentTo: guest.key, at: Date.now() - 25 * 3600000 }));
    await start(desk);
  };
  const heard = () => guest.agents.inputs().join("\n").split(text).length - 1;
  // Guest can acknowledge the saved letter before its agent sees the prompt.
  // Keep the agent opening its session across standby and the receipt check.
  guest.agents.go("hold-session-new");
  reconnect();
  await resume();
  await until(() => fs.existsSync(done), "No original delivery", 35000);
  await until(() => guest.agents.sent("session/new").length, "Guest never began opening the session", 30000);
  assert.equal(heard(), 0);
  await putOnStandby();
  const before = leases.wakes;
  await loseReceipt();
  await until(() => desk.agents.prompts().some(p => /delivered|confirm/i.test(p)), "No notice", 30000);
  assert.doesNotMatch(desk.agents.prompts().join(" "), /not delivered|wasn't delivered/i);
  assert.match(desk.agents.prompts().join(" "), /confirm/i);
  assert.ok(fs.existsSync(pending));
  assert.equal(leases.wakes, before);
  await resume();
  await until(() => fs.existsSync(done), "The saved receipt never settled the original letter", 30000);
  assert.equal(heard(), 0);
  guest.agents.go("finish-session-new");
  assert.equal(await until(heard, "Guest never gave the saved letter to its agent", 30000), 1);

  // Check the same ID again, then let a later letter pass through the same conversation.
  await loseReceipt();
  await until(() => fs.existsSync(done), "The second receipt check never settled", 30000);
  const next = "The next letter after confirmation";
  await tool(desk, "send_message", { to: "ses_docs", text: next });
  await until(() => guest.agents.inputs().some(input => input.includes(next)), "The next letter never arrived", 30000);
  assert.equal(heard(), 1);
});

for (const applied of [true, false])
test("a bot runs after the editing computer leaves " + (applied ? "after applying its edit" : "before handing over its edit"), { timeout: 120000 }, async t => {
  const bot = "bot_reporter1", other = "bot_reporter2";
  const { desk, guest, putOnStandby, start } = await pair(t, (_, guest) => {
    for (const id of [bot, other]) seedBot(guest, id);
  });
  await until(async () => (await desk.ask("GET", "kuvo/bots")).json.elsewhere?.some(row => row.id === bot),
    "The bot never arrived", 30000);
  await putOnStandby();
  const changed = await desk.ask("PATCH", "kuvo/bots/" + bot, { name: "Updated" });
  assert.equal(changed.status, 202, changed.text);
  // Make the first edit temporarily unavailable while leaving the bot
  // itself readable. The sibling tells us the first round has run.
  const file = path.join(guest.home, "run/bots-held-taken.json");
  write(file, "{");
  for (const id of [bot, other]) setWakes(guest.home, id, { wakes: { "1700000000-Wake1": "Due" } });
  await start(guest);
  await until(() => wakesOf(guest.home, other).sent.length, "The sibling never ran", 25000);
  assert.equal(wakesOf(guest.home, bot).sent.length, 0, "The pending edit was ignored");
  if (applied) {
    write(file, "{}");
    await until(() => readJSON(path.join(guest.home, "bots", bot, "bot.json")).name === "Updated",
      "The edit was not applied", 30000);
  }
  await desk.process.stop();
  // A settled edit releases the original job immediately. An edit that
  // never arrives can defer it only until the next round.
  await until(() => wakesOf(guest.home, bot).sent.length, "An old edit answer still blocked the bot",
    applied ? 25000 : 80000);
  assert.equal(wakesOf(guest.home, other).sent.length, 1);
});

test("a silent peer cannot strand scheduled bots or keep a rental running", { timeout: 120000 }, async t => {
  const bot = "bot_reporter1";
  const { desk, guest, relay, putOnStandby, start, rental } = await pair(t, (_, guest) => seedBot(guest, bot), true);
  await putOnStandby();
  setWakes(guest.home, bot, { wakes: { "1700000000-Wake1": "Due" } });
  const address = box => relayAddress(Buffer.from(readJSON(path.join(box.home, "run/link.json")).secret, "base64url"));
  t.after(relay.intercept(address(desk), address(guest), () => true));
  await start(guest);
  await until(() => wakesOf(guest.home, bot).sent.length, "Silent peer stalled the scheduled job", 22000);
  await until(() => rental.drains > 0, "The rental never drained", 70000);
});

test("a missing hold goes directly when the user opens the guest during a pause", { timeout: 90000 }, async t => {
  const { desk, guest, leases, start, waking, connect } = await sleepingDocs(t);
  const operation = await sendDraft(desk, guest, "msg_open", "No longer held");
  await until(() => leases.holds === 1, "Missing first hold", 15000);
  await desk.process.stop();
  leases.expireHolds();
  await start(desk);
  await until(() => leases.receiptRequests, "The expired hold was never checked", 15000);
  const opened = await waking(connect);
  assert.equal(opened.status, 202, opened.text);
  await until(async () => (await desk.ask("GET", "kuvo/data/messages/" + operation)).json?.status === "committed",
    "The sender waited for a receipt for a draft the owner had never seen", 9000);
  assert.equal(leases.holds, 1);
});

test("a held draft reports the broker refusal and waits for the sender's next start", { timeout: 180000 }, async t => {
  const { desk, guest, leases, waking } = await sleepingDocs(t);
  const operation = await sendDraft(desk, guest, "msg_short", "A refused start");
  await until(() => leases.holds === 1, "Missing hold", 15000);
  await until(async () => {
    const view = await desk.ask("GET", "kuvo/peer-session/" + guest.key + "/ses_docs/messages?limit=100&order=desc");
    return view.json.away?.wake === "retry";
  }, "Custody acceptance concealed the refused wake", 10000);
  assert.equal(leases.starts, 0);
  await waking(() => {}, 80000);
  assert.equal(leases.wakes, 2);
  assert.equal(leases.starts, 1);
  assert.equal(leases.holds, 1);
  assert.equal(leases.wakeRequests, 1);
  assert.ok(leases.wakeTimes[1] >= leases.wakeTimes[0] + 59000);
  await committed(desk, [operation]);
});

test("a direct draft waits for the socket even with HTTP up", { timeout: 120000 }, async t => {
  const { desk, guest, leases, relay, waking } = await sleepingDocs(t);
  const reconnect = await disconnectSender(t, relay, desk);
  const operation = await sendDraft(desk, guest, "msg_paste", "a".repeat(30 * 1024));
  // Let one normal retry pass while HTTP would still accept a wake request.
  await delay(6000);
  assert.equal(leases.wakeRequests, 0);
  await waking(reconnect, 30000);
  await committed(desk, [operation]);
  assert.equal(leases.wakes, 1);
});

test("a slow bot check leaves unrelated jobs on time and accepts the late reply", { timeout: 120000 }, async t => {
  const bot = "bot_reporter1";
  const { desk, guest, relay, putOnStandby, start } = await pair(t, (_, guest) => {
    guest.agents.seed("ses_other", { title: "Another job" });
    seedBot(guest, bot);
  });
  await putOnStandby();
  for (const id of [bot, "ses_other"]) setWakes(guest.home, id, { wakes: { "1700000000-Wake1": "Due" } });
  const address = box => relayAddress(Buffer.from(readJSON(path.join(box.home, "run/link.json")).secret, "base64url"));
  const held = [];
  const release = relay.intercept(address(desk), address(guest), frame => { held.push(frame); return true; });
  t.after(release);
  await start(guest);
  await until(() => held.length, "No mail to delay", 15000);
  await until(() => wakesOf(guest.home, "ses_other").sent.length, "The unrelated job waited for bot checks", 8000);
  // Keep the first answer beyond even the startup budget. No fresh answer
  // can make this pass, only the delayed one from the original check.
  await delay(4000);
  assert.equal(wakesOf(guest.home, bot).sent.length, 0);
  for (const frame of held.splice(0)) relay.replay(frame);
  await until(() => wakesOf(guest.home, bot).sent.length, "The first check's late answer was ignored", 15000);
  assert.equal(wakesOf(guest.home, "ses_other").sent.length, 1);
});

test("an expired letter tells the writer without starting the guest", { timeout: 90000 }, async t => {
  const { desk, guest, leases, start } = await sleepingDocs(t);
  await desk.process.stop();
  write(path.join(desk.home, "run/outbox/sending", "ltr_" + "e".repeat(22) + ".json"),
    JSON.stringify({ from: "ses_lead", to: "ses_docs", peer: guest.key, text: "Too late", at: Date.now() - 90000000, wait: false }));
  await start(desk);
  await until(() => leases.wakes || desk.agents.prompts().some(prompt => prompt.includes("24 hours")),
    "The writer never got the delivery failure", 30000);
  assert.equal(leases.wakes, 0);
  assert.equal(desk.agents.prompts().filter(prompt => prompt.includes("24 hours")).length, 1);
});

test("an unbound answer for an unknown session never wakes a guest", { timeout: 90000 }, async t => {
  const { desk, leases } = await sleepingDocs(t);
  const result = await desk.ask("POST", "kuvo/agent-tools", {
    session: "ses_lead", name: "answer_ask", arguments: { session: "ses_unknown", answer: "Blue", reason: "A choice." },
  });
  assert.equal(result.status, 200, result.text);
  assert.equal(result.json.isError, true, result.text);
  assert.match(result.json.text, /ask|no session/i);
  assert.equal(leases.wakes, 0);
});

test("recovering a send after saving its operation keeps the posted letter and its wake", { timeout: 180000 }, async t => {
  const { desk, guest, leases, start, waking, relay } = await sleepingDocs(t);
  const reconnect = await disconnectSender(t, relay, desk);
  const text = "One interrupted message";
  const send = () => desk.ask("POST", "kuvo/agent-tools", {
    name: "send_message", arguments: { to: "ses_docs", text }, session: "ses_lead", operation: "standby-cut",
  });
  const first = await send();
  assert.equal(first.json.sendResult?.outcome, "sent", first.text);
  await desk.process.stop();
  const folder = path.join(desk.home, "run/outbox/sending");
  const file = fs.readdirSync(folder).find(name => name.endsWith(".json") && readJSON(path.join(folder, name)).text === text);
  assert.ok(file);
  const original = readJSON(path.join(folder, file));
  // Restore the exact point after the letter ID and the letter reached
  // disk but before the tool saved its answer.
  const db = new DatabaseSync(messagesFile(desk.home));
  try {
    const letter = file.slice(0, -5);
    const key = createHash("sha256").update(JSON.stringify([
      JSON.stringify(["tool", "kuvo/agent-tools", "ses_lead"]), "standby-cut",
    ])).digest("base64url");
    const result = db.prepare("UPDATE done SET at=NULL, answer=NULL, progress=? WHERE kind='tool' AND id=?")
      .run(JSON.stringify({ to: original.to, letter }), key);
    assert.equal(result.changes, 1);
  } finally { db.close(); }
  await start(desk);
  const replay = await send();
  assert.equal(replay.json.sendResult?.outcome, "sent", replay.text);
  assert.deepEqual(readJSON(path.join(folder, file)), original);
  assert.equal(leases.wakes, 0);
  await waking(reconnect, 30000);
  await until(() => guest.agents.prompts().some(p => p.includes(text)), "Recovered letter never arrived", 90000);
  assert.equal(guest.agents.prompts().join("\n").split(text).length - 1, 1);
  assert.equal(leases.wakes, 1);
});

test("saved legacy letters survive a crash before asking, a 503 and another restart", { timeout: 180000 }, async t => {
  const { desk, guest, leases, start, waking } = await sleepingDocs(t);
  await desk.process.stop();
  // This is the complete outbox of the previous release after publication
  // and before the driver could ask. There is no wake flag on either letter.
  const messages = ["Earlier letter", "Later letter"];
  for (const [i, text] of messages.entries()) {
    write(path.join(desk.home, "run/outbox/sending", "ltr_" + (i ? "b" : "a").repeat(22) + ".json"),
      JSON.stringify({ from: "ses_lead", to: "ses_docs", peer: guest.key, text, at: Date.now() - 10 + i, wait: false }));
  }
  await start(desk);
  await until(() => leases.wakes > 0, "The saved letters never requested a wake", 25000);
  assert.equal(leases.wakes, 1);
  await desk.process.stop();
  await start(desk);
  // A real minute on the sender. Restarting cannot spend another attempt early.
  const retryAt = leases.wakeTimes[0] + 60000;
  await waking(() => {}, 80000);
  assert.ok(leases.wakeTimes[1] >= retryAt - 1000, JSON.stringify(leases.wakeTimes));
  await until(() => guest.agents.prompts().join("\n").includes(messages[1]), "The later letter never arrived", 45000);
  const said = guest.agents.prompts().join("\n");
  for (const text of messages) assert.equal(said.split(text).length - 1, 1);
  assert.ok(said.indexOf(messages[0]) < said.indexOf(messages[1]));
  assert.equal(leases.wakes, 2);
});

test("a fourth draft behind a refused file starts the guest after a restart", { timeout: 180000 }, async t => {
  const { desk, guest, leases, start, waking } = await sleepingDocs(t);
  const operations = [];
  for (let i = 1; i <= 3; i++) {
    leases.nextWakeWindow();
    const files = [{ name: "notes.txt", uri: "data:text/plain;base64," + Buffer.alloc(160000, 88).toString("base64") }];
    operations.push(await sendDraft(desk, guest, "msg_file" + i, "Standby with file " + i, { files }));
    await until(() => leases.wakes >= i, "No attempt for new send " + i, 15000);
    assert.equal(leases.wakes, i);
  }
  await desk.process.stop();
  await start(desk);
  await until(async () => (await desk.ask("GET", "kuvo/computers")).json.computers.some(r =>
    r.key === guest.key && r.sandbox?.standby), "Guest never returned to standby", 30000);
  assert.equal(leases.wakes, 3);
  operations.push(await waking(() => sendDraft(desk, guest, "msg_fourth", "Fourth after refusals")));
  await committed(desk, operations);
  assert.equal(leases.wakes, 4);
});

test("a 30 KiB and a 300 KiB paste each start a sleeping guest once and arrive intact", { timeout: 210000 }, async t => {
  const { desk, guest, leases, putOnStandby, waking } = await sleepingDocs(t);
  for (const kib of [30, 300]) {
    if (kib === 300) await putOnStandby();
    const text = String(kib).padEnd(kib * 1024 - 4, "x") + " end";
    const operation = await waking(() => sendDraft(desk, guest, "msg_long" + kib, text));
    await committed(desk, [operation]);
    await until(() => guest.agents.prompts().some(p => p.includes(text)), "The full paste never arrived", 30000);
    assert.equal(guest.agents.prompts().filter(p => p.includes(text)).length, 1);
  }
  assert.equal(leases.wakes, 2);
});

test("a letter posted offline asks for its first wake on reconnect", { timeout: 180000 }, async t => {
  const { desk, guest, putOnStandby, leases, relay, waking } = await pair(t, (desk, guest) => {
    desk.agents.seed("ses_lead", { title: "Lead" });
    guest.agents.seed("ses_docs", { title: "Docs", updated: Date.now() });
  });
  await until(async () => (await tool(desk, "list_agents")).text.includes("address: ses_docs"),
    "The guest never announced Docs", 30000, 100);
  await putOnStandby();
  const reconnect = await disconnectSender(t, relay, desk);
  const text = "Sent before reconnect";
  const held = await tool(desk, "send_message", { to: "ses_docs", text });
  assert.match(held.text, /relay now/);
  assert.equal(leases.wakes, 0);
  await waking(reconnect);
  await until(() => guest.agents.prompts().some(prompt => prompt.includes(text)),
    "The queued letter never reached the guest", 90000);
  assert.equal(guest.agents.prompts().join("\n").split(text).length - 1, 1);
  assert.equal(leases.wakes, 1);
});

// Shift only the saved request and its deadline. Both queues and their
// recovery run normally, with no change to either computer’s clock.
function shiftReservation(desk, guest, milliseconds) {
  const db = new DatabaseSync(path.join(desk.home, "run/peers", guest.key, "copies.db"));
  try {
    assert.equal(db.prepare("UPDATE line SET json = CAST(json AS INTEGER) + CAST(? AS INTEGER) WHERE name='wake-delay-v1' AND key IN ('through','not_before')").run(milliseconds).changes, 2);
  } finally { db.close(); }
}

async function waitForSessionList(desk, matches) {
  const line = await openLine(desk.listener, "", "kuvo/setup/sessions/list/events", app, 30000);
  try {
    for await (const row of line.frames()) {
      if (row.sessions && matches(row.sessions)) return;
    }
    assert.fail("No matching merged list");
  } finally { line.close(); }
}

async function followDelivery(desk, operation) {
  const line = await openLine(desk.listener, "", "kuvo/data/messages/" + operation + "/events", app, 150000);
  try {
    for await (const row of line.frames()) {
      if (row.status === "pending") continue;
      assert.equal(row.status, "committed", JSON.stringify(row));
      return;
    }
    assert.fail("No delivery receipt");
  } finally { line.close(); }
}

for (const interrupted of [false, true])
test("an ordinary day with five messages in two bursts" + (interrupted ? ", refusals, restart and clock rollback" : ""), { timeout: 360000 }, async t => {
  const bot = "bot_reporter1";
  const { desk, guest, putOnStandby, leases, relay, waking, start } = await pair(t, (desk, guest) => {
    desk.agents.seed("ses_lead", { title: "Lead" });
    seedBot(guest, bot);
    guest.agents.seed("ses_docs", { title: "Docs", updated: Date.now() });
  });
  await until(async () => (await tool(desk, "list_agents")).text.includes("address: ses_docs")
    && (await desk.ask("GET", "kuvo/bots")).json.elsewhere?.some(row => row.id === bot),
    "The guest never announced Docs and Reporter", 30000, 100);
  // The agent directory and app list arrive separately. Only the
  // latter makes the conversation's menu available before standby.
  await waitForSessionList(desk, sessions => sessions.ses_docs);
  const menu = "kuvo/sessions/ses_docs/actions?from=" + guest.key;
  const name = () => readJSON(path.join(guest.home, "bots", bot, "bot.json")).name;
  // Compress only the idle gaps. The two residents handle every request,
  // and the broker records each start, including any unexpected one.
  const edits = [60, 180, 300, 420, 550, 660, 780, 900, 950, 1140];
  let requests = 0, looks = 0, reads = 0, renamed = 0;
  for (let minute = 0; minute < 1440; minute++) {
    if ([0, 542, 1040].includes(minute)) await putOnStandby();
    const asleep = minute <= 480 || minute >= 542 && minute <= 960 || minute >= 1040;
    if (minute % 5 === 0) {
      const seen = await tool(desk, "bot_read", { bot });
      if (asleep) assert.match(seen.text, /on standby/);
      reads++;
    }
    if (minute % 48 === 0) {
      const actions = asleep ? await desk.ask("GET", menu) : await guest.ask("GET", "kuvo/sessions/ses_docs/actions");
      assert.equal(actions.status, 200, actions.text);
      looks++;
    }
    if (edits.includes(minute)) {
      const held = await desk.ask("PATCH", "kuvo/bots/" + bot, { name: "Reporter " + ++renamed });
      assert.equal(held.status, 202, held.text);
    }
    assert.equal(leases.wakes, requests, "unexpected wake at minute " + minute);
    if (minute === 480 || minute === 960) {
      const burst = minute === 480 ? ["first", "second", "third"] : ["fourth", "fifth"];
      const messages = burst.map(n => "Standby letter " + n);
      const post = texts => Promise.all(texts.map(text => tool(desk, "send_message", { to: "ses_docs", text })));
      let answers;
      if (minute === 480) {
        // The app posts to its own box and follows the receipt. Two
        // agent letters then join the same wake.
        let receipt;
        if (interrupted) {
          const operation = await sendDraft(desk, guest, "msg_morning", messages[0]);
          await until(() => leases.wakes === 1, "Missing refused hold", 15000);
          requests++;
          await desk.process.stop();
          shiftReservation(desk, guest, 3600000);
          leases.nextWakeWindow();
          await start(desk);
          await until(async () => (await desk.ask("GET", "kuvo/computers")).json.computers.some(row =>
            row.key === guest.key && row.sandbox?.standby), "Standby lost on restart", 30000);
          receipt = followDelivery(desk, operation);
          // Give the restarted sender a full draft retry to catch a second hold.
          await delay(6500);
          assert.equal(leases.holds, 1, "a restart and clock rollback must not renew custody");
          assert.equal(leases.wakes, requests);
          answers = await waking(() => post(messages.slice(1)), 20000);
        } else {
          await waking(async () => {
            receipt = followDelivery(desk, await sendDraft(desk, guest, "msg_morning", messages[0]));
          }, 15000, async () => {
            answers = await post(messages.slice(1));
            // Keep the guest asleep through a retry of both queues.
            await delay(6000);
            assert.equal(leases.wakes, 1);
          });
        }
        await receipt;
      } else {
        // HTTP is still up. Neither direct send can travel without the socket.
        const reconnect = await disconnectSender(t, relay, desk);
        const text = messages[0] + "x".repeat(30 * 1024);
        const operation = await sendDraft(desk, guest, "msg_afternoon", text);
        const receipt = followDelivery(desk, operation);
        answers = await post(messages.slice(1));
        // Cover both the three-second letter and five-second draft retries offline.
        await delay(6000);
        assert.equal(leases.wakes, requests);
        if (interrupted) {
          leases.acceptWakes = false;
          leases.nextWakeWindow();
          reconnect();
          await until(() => leases.wakes > requests, "Missing refused direct wake", 30000);
          requests++;
          await waking(() => {}, 85000);
        } else {
          await waking(reconnect, 30000);
        }
        await receipt;
      }
      assert.equal(leases.wakes, ++requests);
      for (const answer of answers) assert.equal(answer.sendResult.outcome, "sent", answer.text);
      await until(() => name() === "Reporter " + renamed &&
        messages.every(text => guest.agents.prompts().some(prompt => prompt.includes(text))),
        () => JSON.stringify(guest.agents.prompts()), 90000, 100);
      for (const text of messages)
        assert.equal(guest.agents.prompts().join("\n").split(text).length - 1, 1);
    }
  }
  assert.deepEqual([looks, reads, renamed, leases.starts], [30, 288, 10, 2]);
  assert.equal(name(), "Reporter 9", "the last rename waits for actual work");
  // A restarted sender recovers the receipt without uploading the body.
  assert.equal(leases.holds, 1);
  assert.equal(leases.holdReceipts[0].duplicate, false);
  assert.equal(leases.wakes, interrupted ? 4 : 2);
  assert.equal(leases.wakeRequests, leases.wakes - 1, "every direct request spent exactly one reservation");
  if (interrupted) assert.ok(leases.wakeTimes[3] - leases.wakeTimes[2] >= 59000, JSON.stringify(leases.wakeTimes));
  t.diagnostic(`30 menus, 288 reads, 10 edits, five messages. Broker requests ${leases.wakes}, starts ${leases.starts}, new holds 1, receipt queries ${leases.receiptRequests}.`);
});

test("a requested bot starts its sleeping owner once and is made there", { timeout: 180000 }, async t => {
  const { desk, guest, putOnStandby, waking, leases } = await pair(t, (desk, guest) => {
    installBotWords(desk, guest);
    for (const box of [desk, guest]) {
      write(path.join(box.home, "box/opencode.json"), "{}");
      write(path.join(box.home, "run/welcomed.json"), '{"formatVersion":1}\n');
    }
    const directory = path.join(desk.env.HOME, "work");
    fs.mkdirSync(directory, { recursive: true });
    desk.agents.seed("ses_lead", { directory, title: "Lead", metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } });
  });
  assert.equal((await desk.ask("PATCH", "kuvo/approval", { fullAccess: true })).status, 200);
  for (const box of [desk, guest]) {
    await until(async () => (await box.ask("GET", "kuvo/models/offered?refresh=1")).json?.models?.length,
      "No model was offered", 45000, 250);
  }
  const computer = (await desk.ask("GET", "kuvo/computers")).json.computers.find(row => row.key === guest.key).name;
  await until(async () => (await desk.ask("POST", "kuvo/agent-tools", {
    name: "list_models", arguments: { computer }, session: "ses_lead",
  })).json?.isError === false, "Guest never took work", 45000, 250);
  await putOnStandby();
  assert.equal(leases.wakes, 0);
  const text = "Create Scout on " + computer + " to check the release board.";
  const input = { name: "bot_propose", arguments: {
    computer, name: "Scout", job: "Check the release board.", user_request: text,
  }};
  desk.agents.script(text, [
    { update: { sessionUpdate: "tool_call", toolCallId: "create", kind: "other", title: "mcp__kuvo__call_tool", status: "in_progress", rawInput: input } },
    { mcp: { name: "call_tool", arguments: input } },
    { update: { sessionUpdate: "tool_call_update", toolCallId: "create", status: "completed", rawOutput: "Done." } },
  ]);
  const sent = await waking(() => desk.ask("POST", "kuvo/agents/api/session/ses_lead/prompt", { id: "msg_create01", text }));
  assert.equal(sent.status, 200, sent.text);
  const made = await until(() => desk.agents.heard().find(line => line.mcp)?.mcp, "No tool answer", 60000);
  assert.equal(made.isError, false, made.text);
  const bots = (await guest.ask("GET", "kuvo/bots")).json.bots;
  assert.equal(bots.filter(bot => bot.name === "Scout").length, 1, made.text);
  assert.equal(leases.wakes, 1);
});

test("remove a sleeping computer’s project, retry a refused wake and share the next one", { timeout: 240000 }, async t => {
  let directory, file;
  const { desk, guest, putOnStandby, leases, connect, waking } = await pair(t, (_, guest) => {
    directory = path.join(guest.env.HOME, "Sandbox round trip");
    file = path.join(guest.home, "box/projects.json");
    fs.mkdirSync(directory);
    write(file, JSON.stringify({ version: 1, projects: [{ directory, name: "Sandbox round trip", id: "prj_standby" }] }));
  });
  const query = "?computer=" + guest.key + "&directory=" + encodeURIComponent(directory);
  const preview = mode => desk.ask("GET", "kuvo/projects/remove" + query + "&confirm=" + mode);
  await putOnStandby();
  const kept = await preview("kept");
  assert.equal(kept.status, 200, kept.text);
  assert.equal(kept.json.deleteFolder.can, true);
  assert.equal((await preview("live")).status, 503);
  assert.equal(leases.wakes, 0, "opening or cancelling the question must not start the guest");
  const failure = await connect();
  assert.equal(failure.status, 503, failure.text);
  assert.equal(failure.json.reason, "wakeFailed", failure.text);
  assert.equal(leases.wakes, 1);
  const [first, ready] = await waking(() => Promise.all([connect(), connect()]));
  assert.equal(first.status, 202, first.text);
  const shown = await preview("live");
  assert.equal(shown.status, 200, shown.text);
  assert.deepEqual(kept.json.confirm, shown.json.confirm);
  assert.deepEqual(kept.json.deleteFolder, shown.json.deleteFolder);
  assert.equal(ready.status, 202, ready.text);
  assert.ok(!JSON.parse(fs.readFileSync(file)).projects[0].removed);
  await putOnStandby();
  const removed = await waking(() => desk.ask("DELETE", "kuvo/projects" + query, {}));
  assert.equal(removed.status, 200, removed.text);
  assert.ok(JSON.parse(fs.readFileSync(file)).projects[0].removed);
  assert.ok(fs.existsSync(directory));
});

for (const what of ["bot", "chat", "project"]) {
  test("move a " + what + " to standby and home again, looking first never wakes it", { timeout: 360000 }, async t => {
    const kind = what === "bot" ? "bot" : "chat";
    const session = "ses_traveller", id = kind === "bot" ? "bot_traveller1" : session;
    const { desk, guest, putOnStandby, connect, waking, leases } = await pair(t, (desk, guest) => {
      const bot = path.join(desk.home, "bots", id);
      const directory = what === "project" ? path.join(desk.env.HOME, "travels")
        : kind === "bot" ? path.join(bot, "workspace") : path.join(desk.home, "chats");
      write(path.join(directory, "note"), "a round trip");
      if (what === "project") {
        write(path.join(desk.home, "box/projects.json"), JSON.stringify({ projects: [{ directory, name: "Travels" }] }));
      }
      desk.agents.seed(session, { directory, title: "Traveller", metadata: kind === "bot" ? { kuvo: { bot: id } } : {} });
      if (kind === "bot") {
        installBotWords(desk, guest);
        desk.agents.seed("ses_lead", { title: "Lead" });
        write(path.join(bot, "bot.json"), JSON.stringify({ kuvo: 1, id, name: "Traveller", model: { providerID: providers.agy, id: "acp-test" }, created: "2026-10-22T08:00:00Z" }));
        for (const [name, value] of [["directory", directory], ["session", session], ["via", "bridge"], ["MEMORY.md", "Remember"]]) write(path.join(bot, name), value);
      }
    });
    const places = "kuvo/moves/places?kind=" + kind + "&id=" + id;
    const ready = async (from, to) => until(async () =>
      (await from.ask("GET", places)).json?.places?.find(p => p.key === to.key && p.ok && p.confirm),
      "The owner could not offer the move", 30000);
    const move = (from, to) => from.ask("POST", "kuvo/moves", {
      kind, id, to: to.key, receipt: true, ...(what === "project" && { project: true, env: false }),
    });
    const finish = async (from, to, begun) => {
      assert.equal(begun.status, 202, begun.text);
      const trip = begun.json.move.id;
      await until(async () => {
        const reply = await from.ask("GET", "kuvo/moves/receipt?id=" + trip);
        assert.notEqual(reply.json?.state, "failed", reply.text);
        return reply.json?.state === "done" && !fs.existsSync(path.join(from.home, "run/moves", trip + ".json"));
      }, () => from.process.log() + to.process.log(), 60000);
      assert.ok(fs.existsSync(path.join(to.home, "agents/sessions", session, "session.json")));
    };
    await ready(desk, guest);
    await putOnStandby();
    await ready(desk, guest);
    assert.equal(leases.wakes, 0);
    await finish(desk, guest, await waking(() => move(desk, guest)));
    await ready(guest, desk);
    const before = (await guest.ask("GET", places)).json.places.find(p => p.key === desk.key);
    // Stop only after the new owner has published its copy to the other resident.
    await until(async () => {
      if (kind === "bot") return (await tool(desk, "list_agents")).text.includes("address: " + session);
      const menu = await desk.ask("GET", "kuvo/sessions/" + session + "/actions?from=" + guest.key);
      return menu.status === 200;
    }, "Desk never got the new owner’s listing", 30000, 100);
    await putOnStandby();
    for (let n = 0; n < 30; n++) {
      const menu = await desk.ask("GET", places + "&from=" + guest.key);
      assert.equal(menu.status, 200, menu.text);
      assert.deepEqual(menu.json.places.map(p => [p.key, p.ok]), [[desk.key, true]]);
      if (what === "project") assert.equal(menu.json.places[0].confirm, undefined);
      else assert.deepEqual(menu.json.places[0].confirm, before.confirm);
    }
    if (what === "bot") {
      for (let n = 0; n < 24 * 12; n++) {
        const seen = await tool(desk, "bot_read", { bot: id });
        assert.match(seen.text, /on standby/);
      }
      for (let n = 1; n <= 10; n++) {
        const held = await desk.ask("PATCH", "kuvo/bots/" + id + "?on=" + guest.key, { name: "Traveller " + n });
        assert.equal(held.status, 202, held.text);
      }
    } else {
      const actions = await desk.ask("GET", "kuvo/sessions/" + session + "/actions?from=" + guest.key);
      assert.equal(actions.status, 200, actions.text);
      assert.ok(actions.json.actions.some(action => action.id === "rename"));
      assert.equal(actions.json.actions.some(action => action.id === "move"), what === "chat");
      const question = actions.json.actions.find(action => action.id === "delete").confirm;
      assert.equal(question.named, undefined);
      assert.equal(question.message, "This can’t be undone.");
    }
    assert.equal(leases.wakes, 1);
    const answer = await waking(connect);
    assert.equal(answer.status, 202, answer.text);
    if (what === "bot") {
      const file = path.join(guest.home, "bots", id, "bot.json");
      await until(() => JSON.parse(fs.readFileSync(file)).name === "Traveller 10",
        () => desk.process.log() + guest.process.log() + fs.readFileSync(file, "utf8"), 30000, 100);
    }
    await ready(guest, desk);
    await finish(guest, desk, await move(guest, desk));
    assert.equal(leases.wakes, 2);
  });
}

test("the guest leaves its last usage before standby without an open Insights page", { timeout: 180000 }, async t => {
  const { desk, guest, leases, putOnStandby, rental, traffic } = await pair(t, (desk, guest) => {
    used(desk, 1, 12000, 2000);
    used(guest, 7);
  }, true);
  await until(() => rental.drains > 0, () => guest.process.log(), 90000, 100);
  await putOnStandby();
  // Count the complete encrypted exchange, including both sides of the receipt.
  const bytes = traffic.reduce((sum, [, n]) => sum + n, 0);
  t.diagnostic(`Drain after 12,000 local calls and one remote call: ${bytes} bytes ${JSON.stringify(traffic)}`);
  assert.deepEqual(traffic.map(([who]) => who).sort(), ["desk", "desk", "guest", "guest"]);
  assert.ok(bytes > 0 && bytes < 2048);
  const look = async () => (await desk.ask("GET", "kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC")).json.data;
  let data;
  await until(async () => {
    data = await look();
    return data?.totals?.tokens === 12007 && !data.asOf && !data.updatingComputers;
  }, () => JSON.stringify(data?.computerNotes), 30000, 250);
  assert.equal(data.behindComputers, undefined);
  assert.equal(data.computerNotes, undefined);
  assert.equal(leases.wakes, 0);
  assert.equal(traffic.length, 4, "reading while asleep sent another page or request");
});

test("standby read marks survive a restart and never read a later turn", { timeout: 180000 }, async t => {
  const time = Date.now() - 60000;
  const file = (guest, id) => path.join(guest.home, "agents/sessions", id, "session.json");
  const finish = (guest, id, idle) => {
    const header = JSON.parse(fs.readFileSync(file(guest, id)));
    header.time = { created: time - 10, updated: idle, idle };
    header.outcome = "succeeded";
    write(file(guest, id), JSON.stringify(header));
    write(path.join(path.dirname(file(guest, id)), "messages.json"), JSON.stringify([
      { id: "msg_" + id.slice(4), type: "idle", outcome: "succeeded", time: { created: idle } },
    ]));
  };
  const ids = ["ses_apples", "ses_oranges", "ses_lemons", "ses_figs"];
  let folder;
  const { desk, guest, leases, putOnStandby, start, connect, waking } = await pair(t, (_, box) => {
    seedBot(box, "bot_reporter1");
    folder = path.join(box.env.HOME, "Orchard");
    fs.mkdirSync(folder);
    write(path.join(box.home, "box/projects.json"), JSON.stringify({ projects: [{ directory: folder, name: "Orchard" }] }));
    for (const id of ids) {
      box.agents.seed(id, { directory: id === ids[2] ? folder + " elsewhere" : folder, title: id });
      finish(box, id, time);
    }
  });
  const merged = expected => waitForSessionList(desk, sessions =>
    ids.every((id, i) => sessions[id] && (sessions[id].unread ?? null) === expected[i]));
  await merged([time, time, time, time]);
  await putOnStandby();
  const on = "?computer=" + guest.key;
  const one = () => desk.ask("POST", "kuvo/sessions/" + ids[0] + "/read" + on, {});
  assert.deepEqual((await one()).json, { read: true });
  assert.deepEqual((await one()).json, { read: false });
  await merged([null, time, time, time]);
  const project = "kuvo/sessions/read" + on + "&project=" + encodeURIComponent(folder);
  assert.deepEqual((await desk.ask("POST", project, {})).json, { read: 2 });
  await merged([null, null, time, null]);
  await desk.process.stop();
  await start(desk);
  await merged([null, null, time, null]);
  assert.equal(leases.wakes, 0);
  finish(guest, ids[1], time + 2000);
  setWakes(guest.home, "bot_reporter1", { wakes: { "1700000000-Wake1": "Due" } });
  // Prevent the first receipt from being written without disconnecting
  // the resident. The person must still get in, then the read must catch up.
  const folderToRead = path.dirname(file(guest, ids[0]));
  const protect = process.platform !== "win32" && process.getuid() !== 0;
  if (protect) fs.chmodSync(folderToRead, 0o500);
  try {
    const connected = await waking(connect);
    assert.equal(connected.status, 202, connected.text);
    await until(() => JSON.parse(fs.readFileSync(file(guest, ids[3]))).time.viewed === time,
      "the writable turn in the same batch never arrived", 30000);
    if (protect) {
      const denied = await guest.ask("POST", "kuvo/sessions/" + ids[0] + "/read", {});
      assert.equal(denied.status, 503, denied.text);
    }
    await until(() => wakesOf(guest.home, "bot_reporter1").sent.length,
      "A read receipt held up the scheduled job", 30000);
  } finally {
    if (protect) fs.chmodSync(folderToRead, 0o700);
  }
  await until(() => JSON.parse(fs.readFileSync(file(guest, ids[0]))).time.viewed === time,
    "the guest never got the read mark", 30000);
  await merged([null, time + 2000, time, null]);
  assert.equal(leases.wakes, 1);
});

const bot = "bot_trip1", root = "ses_trip";
function seedTripBot(box, other) {
  installBotWords(box, other);
  const home = path.join(box.home, "bots", bot), directory = path.join(home, "workspace");
  write(path.join(home, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Trip",
    model: { providerID: providers.agy, id: "acp-test" }, created: "2026-10-22T08:00:00Z" }));
  for (const [file, value] of [["directory", directory], ["session", root], ["via", "bridge"]]) write(path.join(home, file), value);
  write(path.join(directory, "note"), "Trip plan");
  box.agents.seed(root, { directory, title: "Trip", metadata: { kuvo: { bot } } });
}

test("one sandbox wake covers a failed session, the next session and the bot", { timeout: 240000 }, async t => {
  const { desk, guest, leases, putOnStandby, waking } = await pair(t, (desk, guest) => {
    seedTripBot(desk, guest);
    const seed = (box, id, title, text) => {
      const directory = path.join(box.home, "chats");
      fs.mkdirSync(directory, { recursive: true });
      box.agents.seed(id, { directory, title, metadata: { kuvo: box === desk ? { startedBy: root } : {} },
        messages: [{ type: "user", text }] });
    };
    seed(desk, "ses_a", "First draft", "Original on Desk");
    seed(guest, "ses_a", "Separate draft", "Original on Guest");
    seed(desk, "ses_b", "Second draft", "Send this one");
  });
  const logs = () => desk.process.log() + guest.process.log();
  const place = async () => (await desk.ask("GET", "kuvo/moves/places?kind=bot&id=" + bot))
    .json?.places?.find(p => p.key === guest.key && p.ok);
  await until(place, logs, 30000);
  await putOnStandby();
  const look = await place();
  assert.equal(look?.companions?.count, 2, JSON.stringify(look));
  assert.equal(look.companions.stayingCount, 0);
  assert.equal(leases.wakes, 0);
  const begun = await waking(() => desk.ask("POST", "kuvo/moves", {
    kind: "bot", id: bot, to: guest.key, receipt: true, takeSessions: look.companions.revision,
  }));
  assert.equal(begun.status, 202, begun.text);
  const outcome = await until(async () => {
    const result = await desk.ask("GET", "kuvo/moves/receipt?id=" + begun.json.move.id);
    assert.notEqual(result.json?.state, "failed", result.text);
    return result.json?.state === "done" && result.json;
  }, logs, 120000);
  assert.match(outcome.note, /One session moved.*First draft.*stayed.*(already|another conversation)/i);
  const words = async (box, id) => (await box.agents.rows(box.listener, id)).filter(r => r.type === "user").map(r => r.text);
  assert.deepEqual(await words(desk, "ses_a"), ["Original on Desk"]);
  assert.deepEqual(await words(guest, "ses_a"), ["Original on Guest"]);
  assert.deepEqual(await words(guest, "ses_b"), ["Send this one"]);
  for (const id of [root, "ses_b"]) assert.ok(!fs.existsSync(path.join(desk.home, "agents/sessions", id, "session.json")));
  const rows = await guest.agents.rows(guest.listener, root);
  assert.equal(rows.filter(row => row.metadata?.kuvo?.notice && /First draft.*stayed/.test(row.text)).length, 1);
  assert.equal(leases.wakes, 1);
  assert.deepEqual(guest.agents.inputs(), []);
});

test("a sleeping bot offers its sessions on the first look and rechecks the exact selection on wake", { timeout: 300000 }, async t => {
  const { desk, guest, leases, putOnStandby, waking, connect } = await pair(t, (desk, guest) => {
    seedTripBot(guest, desk);
    const chats = path.join(guest.home, "chats");
    fs.mkdirSync(chats, { recursive: true });
    const task = (id, title, startedBy, archived = false) => guest.agents.seed(id, {
      directory: chats, title, metadata: {
        kuvo: { startedBy, ...(startedBy === root && { by: { bot } }) },
        ...(archived && { "kuvo.archived": true }),
      },
    });
    task("ses_one", "One", root);
    task("ses_two", "Two", "ses_one");
    task("ses_other", "Two", root, true);
    task("ses_unrelated", "Elsewhere", "ses_unrelatedLead");
  });
  const route = "kuvo/moves/places?kind=bot&id=" + bot;
  const places = async box => {
    const result = await box.ask("GET", route + (box === desk ? "&from=" + guest.key : ""));
    return result.json?.places?.find(place => place.key === desk.key && place.ok);
  };
  const logs = () => desk.process.log() + guest.process.log();
  const live = await until(async () => {
    const place = await places(guest);
    return place?.companions?.count === 2 && place;
  }, logs, 45000);
  await until(async () => {
    const kept = await places(desk);
    return kept?.companions?.revision === live.companions.revision && kept.confirm.title === live.confirm.title;
  }, logs, 45000);
  await putOnStandby();
  for (let n = 0; n < 30; n++) {
    const kept = await places(desk);
    assert.deepEqual(kept.companions, live.companions);
    assert.deepEqual(kept.confirm, live.confirm);
  }
  assert.equal(leases.wakes, 0);
  assert.equal((await waking(connect)).status, 202);
  const awake = await until(async () => {
    const place = await places(guest);
    return place?.companions?.revision === live.companions.revision && place;
  }, logs, 30000);
  assert.deepEqual(awake.confirm, live.confirm);
  // The number and titles are identical. A different session now has the second slot.
  for (const [id, archived] of [["ses_two", true], ["ses_other", false]]) {
    const result = await guest.ask("POST", "kuvo/sessions/" + id + "/archive", { archived });
    assert.equal(result.status, 200, result.text);
  }
  const changed = await until(async () => {
    const current = (await places(guest))?.companions;
    return current?.count === 2 && current.revision !== live.companions.revision && current;
  }, logs, 30000);
  const move = takeSessions => guest.ask("POST", "kuvo/moves", { kind: "bot", id: bot, to: desk.key, receipt: true, takeSessions });
  const refused = await move(live.companions.revision);
  assert.equal(refused.status, 409, refused.text);
  assert.equal((await guest.ask("GET", "kuvo/moves")).json.moves.length, 0);
  const begun = await move(changed.revision);
  assert.equal(begun.status, 202, begun.text);
  await until(async () => {
    const receipt = await guest.ask("GET", "kuvo/moves/receipt?id=" + begun.json.move.id);
    assert.notEqual(receipt.json?.state, "failed", receipt.text);
    return receipt.json?.state === "done";
  }, logs, 90000);
  for (const id of [root, "ses_one", "ses_other"]) assert.ok(fs.existsSync(path.join(desk.home, "agents/sessions", id, "session.json")));
  for (const id of ["ses_two", "ses_unrelated"]) assert.ok(fs.existsSync(path.join(guest.home, "agents/sessions", id, "session.json")));
  assert.equal(leases.wakes, 1);
});

for (const kind of ["chat", "bot"]) test(`an agent previews a sleeping ${kind} without waking its computer`, { timeout: 240000 }, async t => {
  const id = kind === "bot" ? root : "ses_sleep";
  const { desk, guest, leases, putOnStandby, waking } = await pair(t, (desk, guest) => {
    desk.agents.seed("ses_lead", { title: "Lead" });
    if (kind === "bot") return seedTripBot(guest, desk);
    const directory = path.join(guest.home, "chats");
    fs.mkdirSync(directory, { recursive: true });
    guest.agents.seed(id, { directory, title: "Trip", updated: Date.now(), metadata: { kuvo: { chat: directory } } });
  });
  const logs = () => desk.process.log() + guest.process.log();
  const route = "kuvo/moves/places?kind=" + kind + "&id=" + (kind === "bot" ? bot : id) + "&from=" + guest.key;
  // The roster alone has destinations. Wait for the conversation itself
  // to have reached Desk before disconnecting its owner.
  await until(async () => (await desk.ask("GET", route)).json?.places?.some(p =>
    p.key === desk.key && p.ok && p.confirm?.title.includes("Trip")), logs, 45000);
  await putOnStandby();
  const before = leases.wakes;
  const asks = "kuvo/sessions/ses_lead/asks";
  for (const answer of ["reject", "once"]) {
    const shown = await desk.ask("POST", "kuvo/agent-tools", {
      name: "move_session", arguments: { session: id, computer: "Desk" }, session: "ses_lead",
    });
    assert.equal(leases.wakes, before, shown.text);
    assert.equal(shown.json?.isError, false, shown.text);
    const card = await until(async () => (await desk.ask("GET", asks)).json.asks.find(row => row.proposal?.accept), logs, 15000);
    assert.match(card.shown.title, /Trip/);
    assert.equal(leases.wakes, before);
    const decide = () => desk.ask("POST", asks + "/" + card.id, { answer, version: card.proposal.version });
    const result = answer === "once" ? await waking(decide) : await decide();
    assert.equal(result.status, 200, result.text);
  }
  await until(() => fs.existsSync(path.join(desk.home, "agents/sessions", id, "session.json")), logs, 60000);
  assert.equal(leases.wakes, before + 1);
});

test("a bot card still offers Delete after a restart while its owner sleeps", { timeout: 180000 }, async t => {
  const bot = "bot_reporter1";
  const { desk, guest, leases, putOnStandby, start, waking } = await pair(t, (desk, guest) => {
    desk.agents.seed("ses_lead", { title: "Lead" });
    seedBot(guest, bot);
  });
  const offered = async () => (await desk.ask("GET", "kuvo/bots")).json.elsewhere?.some(row => row.id === bot);
  await until(offered, "Guest never advertised Reporter", 30000);
  const route = "kuvo/sessions/ses_lead/asks";
  const card = async () => (await desk.ask("GET", route)).json.asks.find(row => row.proposal);
  await tool(desk, "bot_delete", { bot });
  const open = await until(card, "The question never appeared", 10000);
  assert.equal(open.proposal.accept, "Delete");
  await putOnStandby();
  await desk.process.stop();
  await start(desk);
  await until(async () => await offered() && (await desk.ask("GET", "kuvo/computers")).json.computers.some(
    row => row.key === guest.key && row.sandbox?.standby), "Guest never returned to standby", 45000);
  const resumed = await card();
  assert.equal(resumed?.proposal?.accept, "Delete", JSON.stringify(resumed));
  assert.equal(leases.wakes, 0);
  const answer = await waking(() => desk.ask("POST", route + "/" + resumed.id, {
    answer: "once", version: resumed.proposal.version,
  }));
  assert.equal(answer.status, 200, answer.text);
  assert.equal(leases.wakes, 1);
});

test("a move approval already owns the queue while its sandbox wakes", { timeout: 180000 }, async t => {
  const id = "ses_lead";
  const { desk, guest, putOnStandby, waking } = await pair(t, desk => {
    const directory = path.join(desk.home, "chats");
    fs.mkdirSync(directory, { recursive: true });
    for (const session of [id, "ses_barrier"]) {
      desk.agents.seed(session, { directory, title: session, metadata: { kuvo: { chat: directory } } });
    }
  });
  const logs = () => desk.process.log() + guest.process.log();
  const place = await until(async () => (await desk.ask("GET", "kuvo/moves/places?kind=chat&id=" + id))
    .json?.places?.find(p => p.key === guest.key && p.ok), logs, 30000);
  await putOnStandby();
  const args = { computer: place.name };
  await desk.agents.holdTurn(id, { name: "move_session", args });
  const waiting = { id: "msg_later", text: "Wait until arrival" };
  const added = await desk.ask("POST", "kuvo/sessions/" + id + "/queue/add", waiting);
  assert.equal(added.status, 200, added.text);
  await tool(desk, "move_session", args);
  const asks = "kuvo/sessions/" + id + "/asks";
  const card = await until(async () => (await desk.ask("GET", asks)).json.asks.find(r => r.proposal?.accept), logs, 15000);
  const yes = await waking(() => desk.ask("POST", asks + "/" + card.id, { answer: "once", version: card.proposal.version }), 10000, async () => {
    await desk.agents.finishTurn(id);
    await desk.agents.holdTurn("ses_barrier");
    await desk.agents.finishTurn("ses_barrier");
    assert.ok(!desk.agents.inputs().some(text => text.includes(waiting.text)), "the queue ran while waking");
    const moves = (await desk.ask("GET", "kuvo/moves")).json.moves;
    assert.equal(moves.length, 1, "no durable reservation before the wake");
  });
  assert.equal(yes.status, 200, yes.text);
  await until(() => guest.agents.inputs().some(text => text.includes(waiting.text)), logs, 60000);
  assert.equal(guest.agents.inputs().length, 1);
});
