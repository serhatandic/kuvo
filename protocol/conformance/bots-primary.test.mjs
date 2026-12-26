// A fresh setup creates one welcome bot with no account required. This runs real Rust
// resident processes, a stand-in relay and (for the signed-in case) the scripted Antigravity.
import { readSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, readJSON, until, write, openLine } from "./adapter.mjs";
import { bench, setEngineCredentials } from "./bench.mjs";
import { wakesOf } from "./wakes.mjs";

const kit = fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url));
const headers = { "x-kuvo-from": "app" };

function installKit(computer, fresh = false) {
  write(path.join(computer.home, "bin/bot-words.json"), kit);
  // bench ordinarily represents an already configured computer; this one is new.
  if (fresh) fs.unlinkSync(path.join(computer.home, "run/link.json"));
}

// An already configured computer that finished its first run before Chief existed.
function updated(computer) {
  installKit(computer);
  write(path.join(computer.home, "run/welcomed.json"), '{"formatVersion":1}\n');
}

async function primary(ask) {
  return until(async () => {
    const answer = await ask("GET", "kuvo/bots");
    const id = answer.json?.primaryBot;
    return id && answer.json.bots.find(bot => bot.id === id);
  }, "The welcome bot was not listed.", 30000, 150);
}

async function transcript(ask, session) {
  const result = await ask("GET", `kuvo/agents/api/session/${session}/message`);
  assert.equal(result.status, 200, result.text);
  return result.json.data;
}

const welcome = "Hi, I'm Chief. I run things for you in Kuvo: I can do quick things myself, hand bigger work to sessions and your other bots, keep track of it, and tell you when something needs you. What should we get done, or want a quick look around?";
const job = "Your main bot";
function instructions(computer, bot) {
  return readJSON(path.join(computer.home, "agents/sessions", bot.session, "agent.json")).kuvoInstructions["kuvo.bot"];
}
// The name Kuvo shows for the other computer in the setup, as its main computer lists it.
async function shownName(main) {
  const { computers, you } = (await main("GET", "kuvo/setup")).json;
  const other = computers.find(row => row.key !== you.key);
  assert.ok(other?.name, "The other computer has no name.");
  return other.name;
}
function assertCoordinator(text) {
  for (const word of ["start_session", "send_message", "list_agents", "list_models", "Work Queue", "kuvo_help"]) {
    assert.ok(text.includes(word), word);
  }
}


test("a fresh setup has its greeting before sign-in, and restarting or deleting it never makes another", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  // The CLI is installed but not signed in; its account is the fixture's scratch home.
  a.agents.signOut();
  installKit(a, true);
  let process = a.start();
  let record = await process.ready();
  let ask = a.connect(record);
  const bot = await primary(ask);
  assert.equal(bot.name, "Chief");
  assert.deepEqual(bot.look, { color: "indigo", shape: "round", face: "bright" });
  assert.equal(bot.personality, "preset.mentor");
  assert.equal(bot.job, job);
  assertCoordinator(instructions(a, bot));
  assert.match(instructions(a, bot), /setup-state\.json/);
  assert.equal(bot.jobDetails, "", "its job is what the person adds to its role");
  const page = await ask("GET", `kuvo/bots/${bot.id}/page?memory=apart`, undefined, headers);
  assert.equal(page.status, 200, page.text);
  assert.match(page.json.role, /^Chief is your main bot: /);
  assert.equal(page.json.jobChanged, undefined);
  assert.equal(bot.model, undefined);
  assert.equal((await ask("GET", "kuvo/bots")).json.bots.length, 1);
  assert.equal((await ask("GET", "kuvo/bots")).json.primaryOnboardingDone, false);
  const rows = await transcript(ask, bot.session);
  assert.deepEqual(rows.filter(row => row.type === "assistant").flatMap(row => row.content.map(part => part.text)), [welcome]);
  assert.equal(rows.filter(row => row.type === "user").length, 0);
  assert.deepEqual(a.agents.prompts(), [], "The greeting must not spend a model turn.");
  // (Nor does another first message wait for a sign-in.)
  assert.deepEqual(readJSON(path.join(a.home, "agents/sessions", bot.session, "agent.json")).inbox ?? [], []);
  await until(async () => (await ask("GET", "kuvo/sessions/list")).json?.sessions?.[bot.session]?.unread !== undefined,
    "The greeting did not arrive as unread.");
  const checklist = path.join(a.home, "bots", bot.id, "setup-state.json");
  assert.deepEqual(readJSON(checklist), { formatVersion: 1, computerAdded: false, agentSignedIn: false, firstSessionRun: false, firstBotMade: false });
  assert.deepEqual(wakesOf(a.home, bot.id).wakes, []);

  // A saved OpenCode provider is a sign-in even when its disk-derived model
  // catalog has no connections array entries. Neither a listed model nor an
  // installed engine by itself is evidence of a sign-in.
  write(path.join(a.home, "run", "engine", "catalog.json"), JSON.stringify({
    source: "disk", agent: 0, raw: {
      providers: [{ id: "anthropic" }],
      models: [{ providerID: "anthropic", id: "fixture-model" }],
      accounts: [{ id: "anthropic", connections: [] }]
    }
  }));
  setEngineCredentials(a, [{ integrationID: "anthropic", value: { key: "fixture-only" } }]);
  await until(() => readJSON(checklist).agentSignedIn, "An offline provider sign-in was missed.", 30000, 100);
  setEngineCredentials(a, []);
  await until(() => !readJSON(checklist).agentSignedIn, "An ended provider sign-in stayed in the checklist.", 30000, 100);

  const line = await openLine(record, "", "kuvo/bots/events", headers);
  try {
    const { value } = await line.frames().next();
    assert.equal(value.primaryBot, bot.id);
  } finally { line.close(); }

  await process.stop();
  // A crash could have happened after the description was sealed but before the
  // independent creation receipt. The existing bot itself is then the receipt.
  const receipt = path.join(a.home, "run", "primary-bots", bot.id + ".json");
  fs.unlinkSync(receipt);
  process = a.start();
  ask = a.connect(await process.ready());
  assert.equal((await primary(ask)).id, bot.id);
  assert.ok(fs.existsSync(receipt));
  assert.deepEqual((await transcript(ask, bot.session)).filter(row => row.type === "assistant").flatMap(row => row.content.map(part => part.text)), [welcome]);
  const dismissed = await ask("PATCH", `kuvo/bots/${bot.id}`, { onboardingDismissed: true }, headers);
  assert.equal(dismissed.status, 200, dismissed.text);
  assert.equal((await ask("GET", "kuvo/bots")).json.primaryOnboardingDone, true);
  assertCoordinator(instructions(a, bot));
  assert.doesNotMatch(instructions(a, bot), /setup-state\.json|shows new users around|show them around/);
  // Sign in and choose a model the usual way, without replacing the conversation.
  await process.stop();
  a.agents.signIn();
  process = a.start();
  ask = a.connect(await process.ready());
  assert.doesNotMatch(instructions(a, bot), /setup-state\.json|shows new users around|show them around/);
  const selected = await until(async () => {
    const offered = await ask("GET", "kuvo/models/offered?refresh=1");
    return offered.json?.models?.find(row => row.providerID === "antigravity");
  }, "The signed-in agent never offered a model.", 30000, 150);
  const changed = await ask("PATCH", `kuvo/bots/${bot.id}`, { model: selected }, headers);
  assert.equal(changed.status, 200, changed.text);
  const sent = await ask("POST", `kuvo/sessions/${bot.session}/send`, { id: "msg_afterlogin", words: "How do I start?", delivery: "steer" }, headers);
  assert.equal(sent.status, 200, sent.text);
  const answer = await until(async () => {
    const rows = await transcript(ask, bot.session);
    return rows.some(row => row.type === "idle" && row.outcome === "succeeded") && rows;
  }, "The guide could not answer after sign-in.");
  assert.equal(answer.filter(row => row.type === "assistant" && row.content.some(part => part.text === welcome)).length, 1);
  assert.ok(answer.some(row => row.type === "assistant" && row.content.some(part => part.text === "Done.")));
  assert.equal(a.agents.prompts().length, 1);
  const removed = await ask("DELETE", `kuvo/bots/${bot.id}`, undefined, headers);
  assert.equal(removed.status, 200, removed.text);
  await process.stop();
  process = a.start();
  ask = a.connect(await process.ready());
  const after = await ask("GET", "kuvo/bots");
  assert.equal(after.status, 200, after.text);
  assert.deepEqual(after.json.bots, []);
  assert.equal(after.json.primaryBot, undefined);
  assert.ok(!fs.existsSync(path.join(a.home, "bots", bot.id)));
});

test("an existing setup gets one Chief on update, ready past getting started", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  updated(a);
  const process = a.start();
  const ask = a.connect(await process.ready());
  const bot = await primary(ask);
  assert.equal(bot.name, "Chief");
  const listed = (await ask("GET", "kuvo/bots")).json;
  assert.equal(listed.bots.length, 1);
  assert.equal(listed.primaryBot, bot.id);
  assert.equal(listed.primaryOnboardingDone, true);
  assert.equal(listed.primaryGuide.starters, undefined);
  assert.equal(listed.primaryGuide.checklist.title, "Ready to go");
  assert.equal(listed.primaryGuide.checklist.ready, true);
  // (Chief is listed as it's made; its kept checklist follows.)
  const kept = path.join(a.home, "bots", bot.id, "setup-state.json");
  await until(() => fs.existsSync(kept), "Chief's checklist was never kept.");
  const checklist = readJSON(kept);
  assert.equal(checklist.onboardingDone, true);
  assert.equal(checklist.agentSignedIn, true);
  assert.equal(checklist.firstSessionRun, true);
  assert.doesNotMatch(instructions(a, bot), /setup-state\.json|shows new users around/);
  const link = readSetup(path.join(a.home, "run/link.json"));
  const setup = (await ask("GET", "kuvo/setup")).json.setup;
  assert.equal(link.primaryBotOrigin, undefined);
  assert.deepEqual(link.shared.setupPrimaryBot.value, { setup, id: bot.id });
  const adoption = link.primaryBotAdoption;
  assert.equal(adoption.id, bot.id);
  assert.equal(adoption.setup, setup);
});

test("a setup without its Chief yet says one is coming, until it's there or was deleted", { timeout: 120000 }, async t => {
  const { computer } = await bench(t);
  const a = await computer("Studio");
  installKit(a);
  const running = a.start();
  const ask = a.connect(await running.ready());
  const bots = async () => (await ask("GET", "kuvo/bots")).json;
  await until(async () => (await bots()).primaryComing === true, "Nobody was welcomed here yet: its Chief comes after that.", 20000, 100);
  assert.equal((await bots()).primaryBot, undefined);
  assert.equal((await ask("POST", "kuvo/setup/welcomed", { welcomed: true })).status, 200);
  const seen = [];
  const chief = await until(async () => {
    const said = await bots();
    seen.push(said.primaryComing === true || said.primaryBot !== undefined);
    return said.primaryBot;
  }, "Chief wasn't made.", 20000, 20);
  assert.ok(seen.every(Boolean), "it never says there's none on the way there");
  assert.equal((await bots()).primaryComing, undefined);
  assert.equal((await ask("DELETE", `kuvo/bots/${chief}`, undefined, headers)).status, 200);
  const none = await bots();
  assert.deepEqual([none.primaryBot, none.primaryComing], [undefined, undefined]);
});

test("restarting an updated setup keeps its single Chief", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  updated(a);
  let process = a.start();
  let ask = a.connect(await process.ready());
  const bot = await primary(ask);
  await process.stop();
  process = a.start();
  ask = a.connect(await process.ready());
  const again = await primary(ask);
  assert.equal(again.id, bot.id);
  assert.deepEqual((await ask("GET", "kuvo/bots")).json.bots.map(row => row.id), [bot.id]);
  const renamed = await ask("PATCH", `kuvo/bots/${bot.id}`, { name: "Boss" }, headers);
  assert.equal(renamed.status, 200, renamed.text);
  await process.stop();
  process = a.start();
  ask = a.connect(await process.ready());
  assert.deepEqual((await ask("GET", "kuvo/bots")).json.bots.map(row => [row.id, row.name]), [[bot.id, "Boss"]]);
});

test("a deleted update Chief is not made again", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  updated(a);
  let process = a.start();
  let ask = a.connect(await process.ready());
  const bot = await primary(ask);
  const removed = await ask("DELETE", `kuvo/bots/${bot.id}`, undefined, headers);
  assert.equal(removed.status, 200, removed.text);
  await process.stop();
  process = a.start();
  ask = a.connect(await process.ready());
  const after = (await ask("GET", "kuvo/bots")).json;
  assert.deepEqual(after.bots, []);
  assert.equal(after.primaryBot, undefined);
  assert.ok(fs.existsSync(path.join(a.home, "run", "primary-bots", bot.id + ".json")));
});

test("an updated guest computer gets no Chief of its own", { timeout: 180000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const a = await computer("Studio");
  const b = await computer("Lab");
  updated(a);
  updated(b);
  let mainProcess = a.start();
  let main = a.connect(await mainProcess.ready());
  const bot = await primary(main);
  const setup = await main("GET", "kuvo/setup");
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  write(path.join(b.home, "run/welcomed.json"), '{"formatVersion":1}\n');
  let memberProcess = b.start();
  let member = b.connect(await memberProcess.ready());
  await until(async () => {
    const listed = (await member("GET", "kuvo/bots")).json;
    return listed?.primaryBot === bot.id;
  }, "The joined computer never listed Chief.");
  const listed = (await member("GET", "kuvo/bots")).json;
  assert.deepEqual(listed.bots, []);
  assert.deepEqual(listed.elsewhere.map(row => row.id), [bot.id]);
  assert.equal(readSetup(path.join(b.home, "run/link.json")).primaryBotAdoption, undefined);
  await memberProcess.stop();
  memberProcess = b.start();
  member = b.connect(await memberProcess.ready());
  const again = (await member("GET", "kuvo/bots")).json;
  assert.deepEqual(again.bots, []);
  assert.equal(again.primaryBot, bot.id);
});

test("a crash between making the update Chief and its receipt recovers without a duplicate", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  updated(a);
  let process = a.start();
  let ask = a.connect(await process.ready());
  const bot = await primary(ask);
  const receipt = path.join(a.home, "run", "primary-bots", bot.id + ".json");
  await until(() => fs.existsSync(receipt), "Chief's receipt was never written.");
  await process.stop();
  fs.unlinkSync(receipt);
  process = a.start();
  ask = a.connect(await process.ready());
  const again = await primary(ask);
  assert.equal(again.id, bot.id);
  assert.deepEqual((await ask("GET", "kuvo/bots")).json.bots.map(row => row.id), [bot.id]);
  assert.ok(fs.existsSync(receipt));
});

test("an unreadable deletion list neither stops the computer nor makes a decided Chief", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  updated(a);
  let process = a.start();
  let ask = a.connect(await process.ready());
  const bot = await primary(ask);
  await until(() => fs.existsSync(path.join(a.home, "run", "primary-bots", bot.id + ".json")), "Chief's receipt was never written.");
  await process.stop();
  // Decided but not yet made, with a deletion list that can't be read.
  fs.rmSync(path.join(a.home, "bots", bot.id), { recursive: true });
  fs.unlinkSync(path.join(a.home, "run", "primary-bots", bot.id + ".json"));
  write(path.join(a.home, "bots/deleted.json"), "{ not json");
  process = a.start();
  ask = a.connect(await process.ready());
  const listed = (await ask("GET", "kuvo/bots")).json;
  assert.deepEqual(listed.bots, []);
  assert.ok(!fs.existsSync(path.join(a.home, "bots", bot.id)));
});

for (const fresh of [true, false]) test(`Chief that ${fresh ? "a new" : "an updated"} setup couldn't make as it started is made a while later, once`, { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  if (fresh) installKit(a, true); else updated(a);
  // (Without the words bots are made with, none can be made.)
  const words = path.join(a.home, "bin/bot-words.json");
  fs.unlinkSync(words);
  const process = a.start();
  const ask = a.connect(await process.ready());
  await until(() => /could not make Chief/.test(process.log()), () => `Chief was never tried: ${process.log()}`, 30000);
  assert.deepEqual((await ask("GET", "kuvo/bots")).json.bots, []);
  write(words, kit);
  const bot = await until(async () => {
    const listed = (await ask("GET", "kuvo/bots")).json;
    return listed.bots.find(row => row.id === listed.primaryBot);
  }, "Chief was not tried again.", 60000, 250);
  await until(() => fs.existsSync(path.join(a.home, "run", "primary-bots", bot.id + ".json")), "Chief's receipt was never written.");
  const listed = (await ask("GET", "kuvo/bots")).json;
  assert.deepEqual(listed.bots.map(row => row.id), [bot.id]);
  assert.equal(listed.primaryOnboardingDone === true, !fresh);
});

async function joinAndWait(b, main, bot, leases, welcomed) {
  const setup = (await main("GET", "kuvo/setup")).json;
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main did not claim its relay lease.");
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  if (welcomed) write(path.join(b.home, "run/welcomed.json"), '{"formatVersion":1}\n');
  const process = b.start();
  const ask = b.connect(await process.ready());
  await until(() => {
    const link = readSetup(path.join(b.home, "run/link.json"));
    return link.leadership?.[setup.epoch] && link.shared?.setupPrimaryBot?.value?.id === bot.id;
  }, "The Chief entry never reached the other computer.", 30000, 100);
  return { process, ask };
}

async function handOver(from, to) {
  const current = (await from("GET", "kuvo/setup")).json;
  const next = (await to("GET", "kuvo/setup")).json.you.key;
  const sent = await from("POST", "kuvo/setup/handover", { primary: next, epoch: current.epoch }, { "x-kuvo-from": "mac" }, 30000);
  assert.equal(sent.status, 202, sent.text);
  for (const ask of [from, to]) {
    await until(async () => (await ask("GET", "kuvo/setup")).json?.primary?.key === next, "The main did not move.", 30000);
  }
}

test("the new main does not make a second Chief after the main moves", { timeout: 180000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true, handover: true });
  const a = await computer("Studio");
  const b = await computer("Lab");
  updated(a);
  updated(b);
  const mainProcess = a.start();
  const main = a.connect(await mainProcess.ready());
  const bot = await primary(main);
  const joined = await joinAndWait(b, main, bot, leases, true);
  await handOver(main, joined.ask);
  await joined.process.stop();
  const process = b.start();
  const ask = b.connect(await process.ready());
  await until(async () => {
    const listed = (await ask("GET", "kuvo/bots")).json;
    return listed?.primaryBot === bot.id && listed.bots.length === 0;
  }, "The new main made a second Chief.", 30000, 150);
  assert.equal(readSetup(path.join(b.home, "run/link.json")).primaryBotAdoption, undefined);
  assert.deepEqual(readSetup(path.join(b.home, "run/link.json")).shared.setupPrimaryBot.value.id, bot.id);
});

test("a fresh-install Chief is not made again after the main moves", { timeout: 180000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true, handover: true });
  const a = await computer("Studio");
  const b = await computer("Lab");
  installKit(a, true);
  installKit(b, true);
  const mainProcess = a.start();
  const main = a.connect(await mainProcess.ready());
  const bot = await primary(main);
  assert.deepEqual(readSetup(path.join(a.home, "run/link.json")).shared.setupPrimaryBot.value.id, bot.id);
  const joined = await joinAndWait(b, main, bot, leases, true);
  await handOver(main, joined.ask);
  await joined.process.stop();
  const process = b.start();
  const ask = b.connect(await process.ready());
  await until(async () => {
    const listed = (await ask("GET", "kuvo/bots")).json;
    return listed?.primaryBot === bot.id && listed.bots.length === 0;
  }, "The fresh-install Chief was made again on the other computer.", 30000, 150);
  assert.equal(readSetup(path.join(b.home, "run/link.json")).primaryBotAdoption, undefined);
});

test("a deleted Chief is not made again after the main moves", { timeout: 180000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true, handover: true });
  const a = await computer("Studio");
  const b = await computer("Lab");
  installKit(a, true);
  installKit(b, true);
  const mainProcess = a.start();
  const main = a.connect(await mainProcess.ready());
  const bot = await primary(main);
  const joined = await joinAndWait(b, main, bot, leases, true);
  const removed = await main("DELETE", `kuvo/bots/${bot.id}`, undefined, headers);
  assert.equal(removed.status, 200, removed.text);
  await handOver(main, joined.ask);
  await joined.process.stop();
  const process = b.start();
  const ask = b.connect(await process.ready());
  const listed = (await ask("GET", "kuvo/bots")).json;
  assert.deepEqual(listed.bots, []);
  assert.ok(listed.primaryBot === undefined || listed.primaryBot === bot.id);
  assert.ok(!fs.existsSync(path.join(b.home, "bots", bot.id)));
  assert.deepEqual(readSetup(path.join(b.home, "run/link.json")).shared.setupPrimaryBot.value.id, bot.id);
});

// Setups from before the setup kept its Chief decision: run on the released program
// (0.8.0-beta.66 or before: KUVO_CONFORMANCE_BETA66_BOX_BIN; no public release is), then updated to this one.
const previous = process.env.KUVO_CONFORMANCE_BETA66_BOX_BIN;
const onPrevious = {
  skip: !previous && "Supply 0.8.0-beta.66's executable in KUVO_CONFORMANCE_BETA66_BOX_BIN.",
  timeout: 300000,
};
const linkOf = box => readSetup(path.join(box.home, "run/link.json"));
// The Chiefs a computer has now.
function chiefs(box) {
  const folder = path.join(box.home, "bots");
  if (!fs.existsSync(folder)) return [];
  return fs.readdirSync(folder).filter(id => /^bot_primary[0-9a-f]{20}$/.test(id) && fs.existsSync(path.join(folder, id, "bot.json")));
}

async function addComputer(main, box, leases, welcomed) {
  const setup = (await main("GET", "kuvo/setup")).json;
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main did not claim its relay lease.");
  const joined = await box.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  if (welcomed) write(path.join(box.home, "run/welcomed.json"), '{"formatVersion":1}\n');
  const process = box.start();
  return { process, ask: box.connect(await process.ready()) };
}

async function update(box, running) {
  await running.stop();
  const process = box.start(boxBinary());
  return { process, ask: box.connect(await process.ready()) };
}

const decided = (boxes, why) => until(() => boxes.every(box => linkOf(box).shared?.setupPrimaryBot),
  () => `${why} ${JSON.stringify(boxes.map(box => [linkOf(box).shared?.setupPrimaryBotReports?.value ?? null, fs.existsSync(path.join(box.home, "run/owned-data/edit-outbox")) ? fs.readdirSync(path.join(box.home, "run/owned-data/edit-outbox")).map(f => fs.readFileSync(path.join(box.home, "run/owned-data/edit-outbox", f), "utf8")) : []]))}`, 60000, 150);

async function movedBeforeUpdate(t, deleteFirst) {
  const { computer, leases } = await bench(t, { agents: true, handover: true });
  const released = boxBinary(previous);
  const a = await computer("Studio", released);
  const b = await computer("Lab", released);
  installKit(a, true);
  installKit(b, true);
  let onA = a.start();
  let askA = a.connect(await onA.ready());
  const [id] = await until(() => chiefs(a).length && chiefs(a), "The earlier release made no Chief.", 30000, 150);
  const setup = (await askA("GET", "kuvo/setup")).json.setup;
  let { process: onB, ask: askB } = await addComputer(askA, b, leases, true);
  if (deleteFirst) {
    const removed = await askA("DELETE", `kuvo/bots/${id}`, undefined, headers);
    assert.equal(removed.status, 200, removed.text);
  }
  await handOver(askA, askB);
  assert.equal(linkOf(b).shared.setupPrimaryBot, undefined);
  // Both update, the new main first.
  ({ process: onB, ask: askB } = await update(b, onB));
  ({ process: onA, ask: askA } = await update(a, onA));
  await decided([a, b], "The setup never decided its Chief.");
  return { a, b, id, setup, onA, onB };
}

test("a Chief made before the update stays the only one after the main moved to another computer", onPrevious, async t => {
  const { a, b, id, setup } = await movedBeforeUpdate(t, false);
  assert.deepEqual(linkOf(b).shared.setupPrimaryBot.value, { setup, id });
  assert.deepEqual(chiefs(a), [id]);
  assert.deepEqual(chiefs(b), []);
  assert.equal(linkOf(b).primaryBotAdoption, undefined);
});

test("a Chief deleted before the main moved is not made again on update", onPrevious, async t => {
  const { a, b, setup, onA, onB } = await movedBeforeUpdate(t, true);
  assert.deepEqual(linkOf(b).shared.setupPrimaryBot.value, { setup, settled: true });
  // And not after both restart.
  await update(b, onB);
  await update(a, onA);
  assert.deepEqual([chiefs(a), chiefs(b)], [[], []]);
  assert.equal(linkOf(a).primaryBotAdoption ?? linkOf(b).primaryBotAdoption, undefined);
});

test("a main computer without the app gets Chief once, from another computer's welcome", { timeout: 180000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const a = await computer("Mini");
  const b = await computer("Laptop");
  installKit(a);
  installKit(b);
  let onA = a.start();
  let askA = a.connect(await onA.ready());
  const keyA = (await askA("GET", "kuvo/setup")).json.you.key;
  // Alone and never welcomed (no app on it): it says so, and waits.
  await until(() => linkOf(a).shared?.setupPrimaryBotReports?.value?.[keyA], "The main never reported.", 30000, 100);
  assert.deepEqual(linkOf(a).shared.setupPrimaryBotReports.value[keyA], { welcomed: false });
  let { process: onB, ask: askB } = await addComputer(askA, b, leases, true);
  await decided([a, b], "The setup never decided its Chief.");
  const bot = await primary(askA);
  assert.deepEqual([chiefs(a), chiefs(b)], [[bot.id], []]);
  assert.equal((await askA("GET", "kuvo/bots")).json.primaryOnboardingDone, true);
  // Restarting either makes none again.
  ({ process: onB, ask: askB } = await update(b, onB));
  ({ process: onA, ask: askA } = await update(a, onA));
  await until(async () => (await askB("GET", "kuvo/bots")).json?.primaryBot === bot.id, "The other computer never listed Chief.", 30000, 150);
  assert.deepEqual([chiefs(a), chiefs(b)], [[bot.id], []]);
});

test("a computer still on the earlier release holds the decision until it updates, across restarts", onPrevious, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const released = boxBinary(previous);
  const a = await computer("Studio", released);
  const b = await computer("Lab", released);
  updated(a);
  installKit(b);
  let onA = a.start();
  let askA = a.connect(await onA.ready());
  let { process: onB } = await addComputer(askA, b, leases, true);
  const keyA = (await askA("GET", "kuvo/setup")).json.you.key;
  // Only the main updates: it reports, and waits for the other.
  ({ process: onA, ask: askA } = await update(a, onA));
  await until(() => linkOf(a).shared?.setupPrimaryBotReports?.value?.[keyA], "The main never reported.", 30000, 100);
  await onA.stop();
  assert.equal(linkOf(a).shared.setupPrimaryBot, undefined);
  assert.deepEqual(chiefs(a), []);
  // Restarted while it waits: still none.
  onA = a.start(boxBinary());
  askA = a.connect(await onA.ready());
  assert.equal((await askA("GET", "kuvo/bots")).json.primaryBot, undefined);
  // The other updates: one Chief, on the main.
  ({ process: onB } = await update(b, onB));
  const bot = await primary(askA);
  await decided([a, b], "The decision never reached the other computer.");
  assert.deepEqual([chiefs(a), chiefs(b)], [[bot.id], []]);
  ({ process: onA, ask: askA } = await update(a, onA));
  await update(b, onB);
  assert.equal((await primary(askA)).id, bot.id);
  assert.deepEqual([chiefs(a), chiefs(b)], [[bot.id], []]);
});

test("an existing bot named Chief is kept and a new one is made on update", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  updated(a);
  const id = "bot_chief1";
  const session = "ses_chief1";
  const folder = path.join(a.home, "bots", id);
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name: "Chief", look: { color: "sky", shape: "gem", face: "wink" }, job: "Keep my notes", created: "2026-10-01T09:00:00Z" }));
  write(path.join(folder, "session"), session);
  write(path.join(folder, "directory"), path.join(folder, "workspace"));
  write(path.join(folder, "via"), "bridge");
  write(path.join(folder, "MEMORY.md"), "# Chief's memory\n");
  fs.mkdirSync(path.join(folder, "workspace"), { recursive: true });
  a.agents.seed(session, { title: "Chief", directory: path.join(folder, "workspace"), metadata: { kuvo: { bot: id } } });
  const kept = readJSON(path.join(folder, "bot.json"));
  const process = a.start();
  const ask = a.connect(await process.ready());
  const bot = await primary(ask);
  assert.notEqual(bot.id, id);
  const listed = (await ask("GET", "kuvo/bots")).json;
  assert.ok(listed.bots.some(row => row.id === id && row.name === "Chief"));
  // (The user's bot as it was; the box's own job upgrade may add its job's newer form beside it.)
  const now = readJSON(path.join(folder, "bot.json"));
  for (const [field, value] of Object.entries(kept)) assert.deepEqual(now[field], value, field);
  assert.equal(now.primarySetup, undefined);
  assert.equal(fs.readFileSync(path.join(folder, "MEMORY.md"), "utf8"), "# Chief's memory\n");
});

test("Chief made before any sign-in gets the computer's usual model once one is signed in, and answers", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const a = await computer("Studio");
  a.agents.signOut();
  installKit(a, true);
  let process = a.start();
  let ask = a.connect(await process.ready());
  const bot = await primary(ask);
  assert.equal(bot.model, undefined);
  // An effort can't be set on no model.
  const refused = await ask("PATCH", `kuvo/bots/${bot.id}`, { effort: null }, headers);
  assert.equal(refused.status, 400, refused.text);
  await process.stop();
  a.agents.signIn();
  process = a.start();
  ask = a.connect(await process.ready());
  // Nothing picked: it's given the usual one, its settings show it, and its effort can be set.
  const given = await until(async () => (await primary(ask)).model, "Chief was never given a model.", 30000, 150);
  assert.equal(given.providerID, "antigravity");
  const effort = await ask("PATCH", `kuvo/bots/${bot.id}`, { effort: null }, headers);
  assert.equal(effort.status, 200, effort.text);
  const sent = await ask("POST", `kuvo/sessions/${bot.session}/send`, { id: "msg_firstword", words: "How do I start?", delivery: "steer" }, headers);
  assert.equal(sent.status, 200, sent.text);
  await until(async () => (await transcript(ask, bot.session)).some(row => row.type === "idle" && row.outcome === "succeeded"),
    "Chief could not answer with the model it was given.");
});

test("joining a second computer shares the existing welcome bot and advances its checklist", { timeout: 180000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const a = await computer("Studio");
  const b = await computer("Lab");
  // Only the joining computer is signed in at first.
  a.agents.signOut();
  installKit(a, true);
  installKit(b, true);
  let mainProcess = a.start();
  let main = a.connect(await mainProcess.ready());
  const bot = await primary(main);
  const setup = await main("GET", "kuvo/setup");
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  let memberProcess = b.start();
  let member = b.connect(await memberProcess.ready());
  await until(async () => {
    const result = await member("GET", "kuvo/bots");
    return result.json?.primaryBot === bot.id;
  }, "The joined computer never listed the welcome bot.");
  const listed = (await member("GET", "kuvo/bots")).json;
  assert.deepEqual(listed.bots, []);
  assert.equal(readSetup(path.join(b.home, "run/link.json")).primaryBotOrigin, undefined);
  assert.deepEqual(listed.elsewhere.map(row => row.id), [bot.id]);
  const checklist = path.join(a.home, "bots", bot.id, "setup-state.json");
  await member("GET", "kuvo/models/offered?refresh=1");
  await until(() => readJSON(checklist).computerAdded && readJSON(checklist).agentSignedIn, "Setup facts did not reach the guide.");
  assert.equal(readJSON(checklist).firstSessionRun, false);
  assert.equal(readJSON(checklist).firstBotMade, false);
  // The sign-in fact updates on the merged list, including a false delta.
  b.agents.signOut();
  await until(() => !readJSON(checklist).agentSignedIn, "A signed-out computer's old sign-in stayed.", 30000, 100);
  b.agents.signIn();
  await until(() => readJSON(checklist).agentSignedIn, "The new sign-in did not reach the guide.", 30000, 100);
  // The guide's computer is away while the new computer runs and reads a session.
  // A transient unread/working bit is not sufficient evidence when it comes back.
  await mainProcess.stop();
  const session = "ses_firstnormal";
  const directory = path.join(b.home, "chats", session);
  fs.mkdirSync(directory, { recursive: true });
  b.agents.seed(session, { directory, title: "First chat" });
  const sent = await member("POST", `kuvo/agents/api/session/${session}/prompt`, { id: "msg_firstnormal", text: "Hello" }, headers);
  assert.equal(sent.status, 200, sent.text);
  await until(async () => (await transcript(member, session)).some(row => row.type === "idle" && row.outcome === "succeeded"), "The normal session did not finish.");
  await until(async () => (await member("GET", "kuvo/sessions/list")).json?.sessions?.[session]?.unread !== undefined,
    "The completed normal session did not arrive in the local list.");
  const read = await member("POST", `kuvo/sessions/${session}/read`, {}, headers);
  assert.equal(read.status, 200, read.text);
  await until(async () => {
    const row = (await member("GET", "kuvo/sessions/list")).json?.sessions?.[session];
    return row && row.unread === undefined && row.running !== true;
  }, "The already-read session stayed unread.");
  a.agents.signIn();
  mainProcess = a.start();
  main = a.connect(await mainProcess.ready());
  await until(() => readJSON(checklist).firstSessionRun, "The guide never learned that a session ran.");
  // A signed-in agent and a session that ran finish the setup: no other bot is waited on.
  await until(() => readJSON(checklist).onboardingDone, "Chief's setup waited on a bot being made.");
  assert.equal(readJSON(checklist).firstBotMade, false);
  const model = await until(async () => {
    const offered = await member("GET", "kuvo/models/offered?refresh=1");
    return offered.json?.models?.find(row => row.providerID === "antigravity");
  }, "The signed-in agent never offered a model.", 30000, 150);
  const made = await member("POST", "kuvo/bots", { name: "My bot", model, job: { line: "My first bot", details: "" } }, headers);
  assert.equal(made.status, 201, made.text);
  await until(() => readJSON(checklist).firstBotMade, "The guide never learned that a bot was made.");
  await until(() => readJSON(checklist).onboardingDone && !instructions(a, bot).includes("setup-state.json"),
    "Chief kept its onboarding instructions after completing the checklist.");
  assertCoordinator(instructions(a, bot));
  assert.doesNotMatch(instructions(a, bot), /shows new users around|show them around/);
  assert.equal((await main("GET", "kuvo/bots")).json.primaryOnboardingDone, true);
  await until(async () => (await member("GET", "kuvo/bots")).json?.primaryOnboardingDone === true,
    "The joined computer did not learn onboarding was finished.");
  assert.doesNotMatch((await main("GET", "kuvo/bots")).json.bots[0].job, /shows new users around/);
  // The canonical latch survives a lost checklist projection.
  await mainProcess.stop();
  fs.unlinkSync(checklist);
  mainProcess = a.start();
  main = a.connect(await mainProcess.ready());
  assert.equal((await main("GET", "kuvo/bots")).json.primaryOnboardingDone, true);
  assert.doesNotMatch(instructions(a, bot), /setup-state\.json/);
  // The primary can answer a user on an already signed-in setup.
  const primaryModel = await until(async () => (await main("GET", "kuvo/models/offered?refresh=1")).json?.models?.find(row => row.providerID === "antigravity"), "Main never offered a model.", 30000, 150);
  assert.equal((await main("PATCH", `kuvo/bots/${bot.id}`, { model: primaryModel }, headers)).status, 200);
  const prompted = await main("POST", `kuvo/sessions/${bot.session}/send`, { id: "msg_askchief", words: "How does Kuvo work?", delivery: "steer" }, headers);
  assert.equal(prompted.status, 200, prompted.text);
  await until(async () => (await transcript(main, bot.session)).some(row => row.type === "idle" && row.outcome === "succeeded"), "The guide did not answer.");
  assert.match(JSON.stringify(a.agents.heard()), /kuvo_help/);

  const removed = await main("DELETE", `kuvo/bots/${bot.id}`, undefined, headers);
  assert.equal(removed.status, 200, removed.text);
  await until(async () => {
    const result = await member("GET", "kuvo/bots");
    const listed = result.json;
    return result.status === 200 && Array.isArray(listed?.bots) &&
      listed.primaryBot === undefined && !listed.elsewhere?.some(row => row.id === bot.id);
  }, "The other computer kept a deleted welcome bot.");
  await memberProcess.stop();
  memberProcess = b.start();
  member = b.connect(await memberProcess.ready());
  const after = await member("GET", "kuvo/bots");
  assert.equal(after.status, 200, after.text);
  assert.equal(after.json.primaryBot, undefined);
  assert.deepEqual(after.json.bots.map(row => row.id), [made.json.bot.id]);
});

for (const [used, brokenJob] of [[false, false], [true, false], [true, true]]) {
  test(`joining a standalone computer ${brokenJob ? "keeps serving when its former Chief's job is unreadable" : used ? "keeps a used welcome bot as ordinary" : "drops its unused welcome bot"}`, { timeout: 180000 }, async t => {
    const { computer, leases } = await bench(t, { agents: true });
    const a = await computer("Studio");
    const b = await computer("Lab");
    installKit(a, true);
    installKit(b, true);
    if (!used) b.agents.signOut();
    const main = a.connect(await a.start().ready());
    const own = await primary(main);
    let process = b.start();
    let member = b.connect(await process.ready());
    const former = await primary(member);
    assert.notEqual(former.id, own.id);
    let before;
    if (used) {
      const model = await until(async () =>
        (await member("GET", "kuvo/models/offered?refresh=1")).json?.models?.find(row => row.providerID === "antigravity"),
        "The signed-in agent never offered a model.");
      assert.equal((await member("PATCH", `kuvo/bots/${former.id}`, { model }, headers)).status, 200);
      const sent = await member("POST", `kuvo/sessions/${former.session}/send`,
        { id: "msg_beforejoin", words: "Hello Chief", delivery: "steer" }, headers);
      assert.equal(sent.status, 200, sent.text);
      before = await until(async () => {
        const rows = await transcript(member, former.session);
        return rows.some(row => row.type === "idle" && row.outcome === "succeeded") && rows;
      }, "The standalone guide did not answer.");
      // A name the user gave it stays when it's kept.
      if (brokenJob) assert.equal((await member("PATCH", `kuvo/bots/${former.id}`, { name: "Boss" }, headers)).status, 200);
    } else {
      // Reading the greeting is not sending it a message.
      assert.equal((await member("POST", `kuvo/sessions/${former.session}/read`, {}, headers)).status, 200);
    }
    await process.stop();
    const folder = path.join(b.home, "bots", former.id);
    const descriptor = path.join(folder, "bot.json");
    let savedJob;
    if (brokenJob) {
      const saved = readJSON(descriptor);
      savedJob = saved.offlineJob;
      write(descriptor, JSON.stringify({ ...saved, offlineJob: "unreadable" }));
    }
    const setup = await main("GET", "kuvo/setup");
    const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
    const joined = await b.join(invite.json.code);
    assert.equal(joined.code, 0, joined.log);
    process = b.start();
    member = b.connect(await process.ready());
    await until(async () => (await member("GET", "kuvo/bots")).json?.primaryBot === own.id,
      "The joined computer did not list the setup's welcome bot.");
    const local = (await member("GET", "kuvo/bots")).json;
    assert.deepEqual(local.bots.map(row => row.id), used ? [former.id] : []);
    assert.deepEqual(local.elsewhere.map(row => row.id), [own.id]);
    await until(async () => {
      const list = (await main("GET", "kuvo/bots")).json;
      return list?.primaryBot === own.id && list.elsewhere.some(row => row.id === former.id) === used;
    }, "The setup did not list the retained bots.");
    if (used) {
      // Kept, it's named after its computer everywhere; the setup's own stays the only plain Chief.
      const name = brokenJob ? "Boss" : `Chief (${await shownName(main)})`;
      assert.equal(local.bots[0].name, name);
      assert.deepEqual(local.bots[0].look, former.look);
      assert.equal(local.elsewhere[0].name, "Chief");
      await until(async () => {
        const list = (await main("GET", "kuvo/bots")).json;
        return list?.elsewhere.find(row => row.id === former.id)?.name === name && list.bots.find(row => row.id === own.id)?.name === "Chief";
      }, `The setup did not list the retained bot as ${name}.`);
      if (!brokenJob) {
        assert.ok(instructions(b, former).includes(name), "The retained bot was not told its name.");
        assert.equal((await member("GET", `kuvo/agents/api/session/${former.session}`)).json.data.title, name);
      }
      assert.equal(readJSON(descriptor).primarySetup, undefined);
      if (brokenJob) {
        assert.ok(readJSON(descriptor).primaryJoin, "The interrupted cleanup has no retry marker.");
      } else {
        await until(() => !instructions(b, former).includes("setup-state.json"), "The former Chief retained obsolete onboarding instructions.");
      }
      assert.deepEqual(await transcript(member, former.session), before);
    } else {
      assert.ok(!fs.existsSync(folder));
      const gone = await member("GET", `kuvo/agents/api/session/${former.session}`);
      assert.equal(gone.status, 404, gone.text);
    }
    await process.stop();
    if (brokenJob) write(descriptor, JSON.stringify({ ...readJSON(descriptor), offlineJob: savedJob }));
    process = b.start();
    member = b.connect(await process.ready());
    assert.deepEqual((await member("GET", "kuvo/bots")).json.bots.map(row => row.id), used ? [former.id] : []);
    if (brokenJob) {
      assert.equal(readJSON(descriptor).primaryJoin, undefined);
      assert.doesNotMatch(instructions(b, former), /setup-state\.json/);
      assert.deepEqual(await transcript(member, former.session), before);
    }
    if (used && !brokenJob) {
      await until(async () => (await member("GET", "kuvo/bots")).json?.primaryBot === own.id,
        "The joined computer did not restore the primary after restart.");
      // A remote user can dismiss the retained setup's onboarding, just like Edit Bot.
      const dismissed = await member("PATCH", `kuvo/bots/${own.id}`, { onboardingDismissed: true }, headers);
      assert.equal(dismissed.status, 202, dismissed.text);
      await until(async () => (await member("GET", "kuvo/bots")).json?.primaryOnboardingDone === true,
        "The remote dismissal did not reach the primary's computer.");
      await until(() => !instructions(a, own).includes("setup-state.json"), "Chief did not receive the dismissed instructions.");
      assertCoordinator(instructions(a, own));
      assert.doesNotMatch(instructions(a, own), /setup-state\.json|shows new users around/);
    }
  });
}

test("a used Chief kept by an earlier release is named after its computer once, and leaving the setup ends with one Chief", { timeout: 180000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const a = await computer("Studio");
  const b = await computer("Lab");
  installKit(a, true);
  installKit(b, true);
  const main = a.connect(await a.start().ready());
  const own = await primary(main);
  let process = b.start();
  let member = b.connect(await process.ready());
  const former = await primary(member);
  const sent = await member("POST", `kuvo/sessions/${former.session}/send`,
    { id: "msg_beforejoin", words: "Hello Chief", delivery: "steer" }, headers);
  assert.equal(sent.status, 200, sent.text);
  await until(async () => (await transcript(member, former.session)).some(row => row.type === "idle"), "The standalone guide did not answer.");
  await process.stop();
  const setup = (await main("GET", "kuvo/setup")).json;
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main did not claim its relay lease.");
  const joined = await b.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const descriptor = path.join(b.home, "bots", former.id, "bot.json");
  // As an earlier release kept it: an ordinary bot, still plainly Chief.
  const { primaryJoin, ...kept } = readJSON(descriptor);
  assert.ok(primaryJoin);
  assert.equal(kept.name, "Chief");
  write(descriptor, JSON.stringify(kept));
  // (Its first run was finished, as on any computer that's used.)
  write(path.join(b.home, "run/welcomed.json"), '{"formatVersion":1}\n');
  const restart = async () => {
    await process.stop();
    process = b.start();
    member = b.connect(await process.ready());
  };
  const nameOf = async id => (await member("GET", "kuvo/bots")).json.bots.find(row => row.id === id)?.name;
  process = b.start();
  member = b.connect(await process.ready());
  const named = `Chief (${await shownName(main)})`;
  assert.equal(await nameOf(former.id), named);
  assert.ok(instructions(b, former).includes(named), "The retained bot was not told its name.");
  await until(async () => (await main("GET", "kuvo/bots")).json?.elsewhere.some(row => row.id === former.id && row.name === named),
    "The setup did not list the bot's new name.");
  // A later name is the user's, "Chief" too, also once the time of that edit is forgotten.
  assert.equal((await member("PATCH", `kuvo/bots/${former.id}`, { name: "Chief" }, headers)).status, 200);
  await process.stop();
  const { edited, ...renamed } = readJSON(descriptor);
  assert.ok(edited.name);
  write(descriptor, JSON.stringify(renamed));
  fs.rmSync(path.join(path.dirname(descriptor), "edited.json"), { force: true });
  await restart();
  assert.equal(await nameOf(former.id), "Chief");
  assert.equal((await member("PATCH", `kuvo/bots/${former.id}`, { name: named }, headers)).status, 200);
  assert.equal((await main("GET", "kuvo/bots")).json.bots.find(row => row.id === own.id).name, "Chief");
  // Out of the setup again, this computer has one Chief of its own beside the bot it kept.
  const key = (await member("GET", "kuvo/setup")).json.you.key;
  const removed = await main("POST", `kuvo/computers/${key}/unlink`, { operation: Buffer.alloc(16, 61).toString("base64url") }, headers);
  assert.equal(removed.status, 200, removed.text);
  await until(() => {
    const link = readSetup(path.join(b.home, "run/link.json"));
    return link.setup?.role === "primary" && !link.localUnlink;
  }, "Lab did not finish leaving.", 30000);
  const alone = async when => {
    const chief = await primary(member);
    assert.notEqual(chief.id, former.id, when);
    const { bots } = (await member("GET", "kuvo/bots")).json;
    assert.deepEqual(bots.map(row => row.name).sort(), ["Chief", named], when);
  };
  await alone("After leaving");
  await restart();
  await alone("After a restart");
});
