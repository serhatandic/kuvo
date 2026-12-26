// New Bot's one sentence goes to Chief, or to a session on this computer where Chief can't answer
// now (PROTOCOL.md, "Bots": `kuvo/bots/describe`). The box says which, in words and with the button.
// Real: the boxes. Stand-ins: the agent (a scripted Antigravity) and the relay.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { leaveToEarlier } from "./setup-store.mjs";

const app = { "x-kuvo-from": "app" };
const kit = fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url));

/** A computer set up before Chief existed, which gets one as it starts. */
function ready(box) {
  write(path.join(box.home, "box/opencode.json"), "{}");
  write(path.join(box.home, "bin/bot-words.json"), kit);
  write(path.join(box.home, "run/welcomed.json"), '{"formatVersion":1}\n');
}
const chief = (ask, ms = 45000) => until(async () => {
  const said = (await ask("GET", "kuvo/bots", undefined, app, 30000)).json;
  return said?.primaryBot && [...said.bots, ...said.elsewhere ?? []].find(bot => bot.id === said.primaryBot);
}, "Chief was not listed.", ms, 150);
const describe = async ask => {
  const said = await ask("GET", "kuvo/bots/describe", undefined, app, 30000);
  assert.equal(said.status, 200, said.text);
  return said.json;
};
const says = (ask, words) => {
  let last;
  return until(async () => (last = await describe(ask), words.test(last.words) && last), () => `It says: ${JSON.stringify(last)}`, 90000, 250);
};
const offered = ask => until(async () => (await ask("GET", "kuvo/models/offered?refresh=1", undefined, app, 30000)).json?.models?.length, "No model was offered.", 45000, 250);

test("a bot is described to Chief; with Chief's model used up it says until when, and with no Chief a session takes it", { timeout: 180000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Studio");
  ready(box);
  const ask = box.connect(await box.start().ready());
  const bot = await chief(ask);
  await offered(ask);

  const said = await says(ask, /^Describe it to /);
  assert.deepEqual([said.to, said.bot, said.session, said.button], ["chief", bot.id, bot.session, `Ask ${bot.name}`]);
  assert.equal(said.words, `Describe it to ${bot.name}. You see the bot before it’s made.`);
  assert.ok(said.asks.length, "what makes the sentence a request for a bot");

  // Nothing else here has room, so it waits for Chief: said with the time, never as if it were now.
  const hold = path.join(box.home, "run/work/unanswering.json");
  const at = Date.now();
  write(hold, JSON.stringify([{ key: "antigravity", scope: "provider", why: "Used up.", at, until: at + 95 * 60000 }]));
  const used = await says(ask, /usage limit until \d\d:\d\d|usage limit until \w{3} \d\d:\d\d/);
  assert.equal(used.to, "chief");
  assert.match(used.words, /starts on it then\.$/);
  fs.rmSync(hold);

  const gone = await ask("DELETE", `kuvo/bots/${bot.id}`, undefined, app, 30000);
  assert.equal(gone.status, 200, gone.text);
  const session = await says(ask, /^Describe it in a session/);
  assert.deepEqual([session.to, session.button, session.bot], ["session", "Start a Session", undefined]);
  assert.doesNotMatch(session.words, /Chief/, "no word about a Chief they deleted");
});

const previous = process.env.KUVO_CONFORMANCE_BETA102_BOX_BIN;

/** Studio, then Lab joined to it; Chief lives on Studio. */
async function two(t, implementation) {
  const { computer, leases } = await bench(t, { agents: true });
  const [studio, lab] = [await computer("Studio"), await computer("Lab")];
  ready(studio);
  let main = studio.start();
  const ask = studio.connect(await main.ready());
  const bot = await chief(ask);
  const setup = (await ask("GET", "kuvo/setup", undefined, app, 30000)).json;
  const invite = await ask("POST", "kuvo/computers/add/code", {}, app, 30000);
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  // (A released program asks the real service about a setup code: this version joined for it.)
  if (implementation) {
    await main.stop();
    leaveToEarlier(studio.home);
    main = studio.start(implementation);
    await main.ready();
  }
  ready(lab);
  const there = lab.connect(await lab.start().ready());
  await offered(there);
  return { main, there, bot };
}

test("Chief on another computer takes it from here too, and a session here does while that one is offline", { timeout: 300000 }, async t => {
  const { main, there, bot } = await two(t);
  const said = await says(there, /^Describe it to /);
  assert.deepEqual([said.to, said.bot, said.session], ["chief", bot.id, bot.session]);
  await main.stop();
  const away = await says(there, /offline/);
  assert.match(away.words, new RegExp(`^${bot.name} is on Studio, offline( since .+)?\\. A session on this (Mac|computer) can do it now\\.$`));
  assert.deepEqual([away.to, away.button, away.bot], ["session", "Start a Session", bot.id]);
});

test("Chief's computer has an older Kuvo: a session here takes it until it has updated", {
  skip: !previous && "Supply 0.8.0-beta.102's executable in KUVO_CONFORMANCE_BETA102_BOX_BIN.", timeout: 300000,
}, async t => {
  const released = boxBinary(previous);
  // (0.8.0-beta.66 and before gave a computer that was set up already no Chief.)
  const { computer } = await bench(t, { agents: true });
  const alone = await computer("Alone", released);
  ready(alone);
  const first = alone.start(released);
  const has = await chief(alone.connect(await first.ready()), 15000).catch(() => null);
  await first.stop();
  if (!has) return t.skip("That release has no Chief here.");
  const { there, bot } = await two(t, released);
  const said = await says(there, /has updated/);
  assert.match(said.words, new RegExp(`^${bot.name} can do this once Studio has updated\\. A session on this`));
  assert.equal(said.to, "session");
});
