// Who may use a Vault item, where your bots live on more than one computer: any of them can be picked
// on any computer (from what each already told the others of its bots), and the one picked is the one
// that gets it, on the computer it lives on.
import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

// Where Mini isn't the main computer it runs KUVO_LEAD_BIN once it joined, where that's given: an
// older release. (Never as the main one: a release build makes its setup codes at the real service.)
const older = process.env.KUVO_LEAD_BIN ? boxBinary(process.env.KUVO_LEAD_BIN) : undefined;
const app = { "x-kuvo-from": "app", "x-kuvo-confirms-you": "1" };
const made = "fixture-only-any-bot-key";
const session = id => `ses_${id.replace(/_/g, "")}`;
const look = { color: "sky", shape: "gem", face: "wink" };

function bot(box, id, name) {
  const folder = path.join(box.home, "bots", id);
  const at = "2026-10-01T09:00:00Z";
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, job: "Helps", look, created: at, updated: at }));
  write(path.join(folder, "session"), session(id));
  box.agents.seed(session(id), { title: name, directory: folder });
}

async function ok(asked) {
  const answer = await asked;
  assert.ok(answer.status < 300, `${answer.status} ${answer.text}`);
  return answer.json;
}
const rows = async ask => (await ok(ask("GET", "kuvo/settings/vault", undefined, app))).groups.flatMap(group => group.rows);
const list = async ask => (await rows(ask)).find(row => row.id === "items");
const adding = async ask => (await list(ask)).add.menu.find(kind => kind.id === "add-key");
const offered = action => action.form.fields.find(field => field.id === "who").many;
const add = async (ask, values, tail = "") => {
  const action = await adding(ask);
  return ask("POST", "kuvo/settings/vault/items/add-key" + tail, { was: action.form.revision ?? action.was, values: { value: made, ...values } }, app);
};
const grants = async (ask, id) => (await ok(ask("GET", "kuvo/vault/grants", undefined, app))).grants.filter(grant => grant.item === id);
/** What `bot` is told it may use, by the tool it has for it, in a turn of its own that waits on it. */
async function mayUse(box, ask, bot, holds) {
  const said = `What may ${bot} use?`;
  box.agents.script(said, [
    { update: { sessionUpdate: "tool_call", toolCallId: `call_${bot}`, kind: "other", title: "mcp__kuvo__vault_items", status: "in_progress", rawInput: {} } },
    { until: `${bot}-done` },
  ]);
  await ok(ask("POST", `kuvo/agents/api/session/${session(bot)}/prompt`, { id: `msg_${bot}`, text: said }, app));
  let told;
  await until(async () => holds(told = (await ok(ask("POST", "kuvo/vault/tools", { session: session(bot), name: "vault_items", arguments: {} }))).text), () => `${bot} was told: ${told}`, 30000);
}

for (const main of ["Mini", "MacBook"]) test(`an item is kept to a bot of another computer, picked by its name and computer, and only it gets it (${main} is the main computer)`, { timeout: 180000 }, async t => {
  const asks = () => ({ KUVO_VAULT_AGENTS: "1" });
  const { computer, leases } = await bench(t, { agents: true });
  const mini = await computer("Mini", undefined, asks), book = await computer("MacBook", undefined, asks);
  bot(mini, "bot_far1", "Helper");
  bot(mini, "bot_far2", "Foreman");
  bot(book, "bot_near1", "Helper");
  const [first, second] = main === "Mini" ? [mini, book] : [book, mini];
  const started = first.start();
  const onFirst = first.connect(await started.ready());
  const setup = await ok(onFirst("GET", "kuvo/setup"));
  const invite = await ok(onFirst("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" }));
  await until(() => leases.leaseFor(setup.setup), "the main did not claim its lease");
  const joined = await second.join(invite.code);
  assert.equal(joined.code, 0, joined.log);
  const next = second.start(second === mini ? older : undefined);
  const onSecond = second.connect(await next.ready());
  const [there, running, onMini, onBook] = main === "Mini" ? [started, next, onFirst, onSecond] : [next, started, onSecond, onFirst];
  await until(async () => (await ok(onBook("GET", "kuvo/bots"))).elsewhere?.length === 2, "the MacBook never heard of Mini's bots", 90000, 500);

  // Each bot of the setup, with its computer where it isn't the one asked or another has its name.
  const many = await until(async () => { const many = offered(await adding(onBook)); return many?.choices.length === 3 && many; }, "not every bot is offered", 20000);
  assert.deepEqual(many.choices.map(({ id, title, line }) => [id, title, line.replace(/^This .+/, "here")]), [
    ["bot_far2", "Foreman", "Mini"], ["bot_near1", "Helper", "here"], ["bot_far1", "Helper", "Mini"],
  ]);
  assert.deepEqual(many.choices[0].face, { bot: "bot_far2", ...look });

  await ok(add(onBook, { name: "Deploy key", who: "some", bots: ["bot_far2"] }));
  const item = async ask => (await list(ask)).items.find(row => row.title === "Deploy key");
  const kept = (await item(onBook)).id.slice("item-".length);
  assert.deepEqual((await grants(onBook, kept)).map(({ who, how }) => [who.bot, how]), [["bot_far2", "own"]]);
  await mayUse(mini, onMini, "bot_far2", said => said.includes("Deploy key"));
  for (const [box, ask, id] of [[mini, onMini, "bot_far1"], [book, onBook, "bot_near1"]]) {
    await mayUse(box, ask, id, said => !/isn't running in it/.test(said) && !said.includes("Deploy key"));
  }

  // Later on, on the item itself.
  const change = async (values) => {
    const who = (await item(onBook)).actions.find(action => action.id === "who");
    return ok(onBook("POST", `kuvo/settings/vault/item-${kept}/who`, { was: who.form.revision ?? who.was, values }, app));
  };
  await change({ "bot-bot_far1": "ask", "bot-bot_far2": "no" });
  assert.deepEqual((await grants(onBook, kept)).map(({ who, how }) => [who.bot, how]), [["bot_far1", "ask"]]);

  // What's kept only on the MacBook, Mini's bots could never use: said, and not saved.
  const here = { name: "Local key", who: "some", bots: ["bot_near1", "bot_far1"], onlyHere: true };
  const checked = await ok(add(onBook, here, "/check"));
  assert.equal(checked.ready, false);
  assert.match(checked.fields.find(field => field.id === "who").words, /Helper lives on Mini/);
  assert.equal((await add(onBook, here)).status, 400);
  await ok(add(onBook, { ...here, bots: ["bot_near1"] }));
  // One nobody lists isn't given anything, whatever was sent.
  assert.equal((await add(onBook, { name: "Other key", who: "some", bots: ["bot_gone"] })).status, 400);

  // Mini off, and the MacBook started again with nobody to ask: Mini's bots are there from the first
  // look, and so is what they may use.
  await there.stop();
  await running.stop();
  const again = book.connect(await book.start().ready());
  assert.deepEqual(offered(await adding(again)).choices.map(choice => choice.id), ["bot_far2", "bot_near1", "bot_far1"]);
  const row = (await item(again)).actions.find(action => action.id === "who").form.fields.find(field => field.id === "bot-bot_far1");
  assert.deepEqual([row.title, row.value], ["Helper", "ask"]);
});
