// Who may use a Vault item, where your bots live on more than one computer: any of them can be picked
// on any computer (from what each already told the others of its bots), and the one picked is the one
// that gets it, on the computer it lives on.
import assert from "node:assert/strict";
import { rmSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { withBots } from "./vault-page.mjs";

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
const page = async ask => ok(ask("GET", "kuvo/settings/vault", undefined, app));
const rows = async ask => withBots(await page(ask)).groups.flatMap(group => group.rows);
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

/** Mini and the MacBook in one setup, `main` leading it, once the MacBook heard of Mini's `there` bots. */
async function pair(t, main, seed, there) {
  const asks = () => ({ KUVO_VAULT_AGENTS: "1" });
  const { computer, leases } = await bench(t, { agents: true });
  const mini = await computer("Mini", undefined, asks), book = await computer("MacBook", undefined, asks);
  seed(mini, book);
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
  const [onMini, onBook] = main === "Mini" ? [onFirst, onSecond] : [onSecond, onFirst];
  await until(async () => (await ok(onBook("GET", "kuvo/bots"))).elsewhere?.length === there, "the MacBook never heard of Mini's bots", 90000, 500);
  const [miniRuns, bookRuns] = main === "Mini" ? [started, next] : [next, started];
  return { mini, book, onMini, onBook, miniRuns, bookRuns };
}

for (const main of ["Mini", "MacBook"]) test(`an item is kept to a bot of another computer, picked by its name and computer, and only it gets it (${main} is the main computer)`, { timeout: 180000 }, async t => {
  const { mini, book, onMini, onBook, miniRuns, bookRuns } = await pair(t, main, (mini, book) => {
    bot(mini, "bot_far1", "Helper");
    bot(mini, "bot_far2", "Foreman");
    bot(book, "bot_near1", "Helper");
  }, 2);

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
  // Nor later on, on the item itself, whose sheet doesn't offer them.
  const local = (await list(onBook)).items.find(row => row.title === "Local key");
  const who = local.actions.find(action => action.id === "who");
  assert.ok(!who.form.fields.some(field => field.id === "bot-bot_far1"));
  const given = await onBook("POST", `kuvo/settings/vault/${local.id}/who`, { was: who.form.revision, values: { "bot-bot_far1": "own" } }, app);
  assert.deepEqual([given.status, /Helper lives on Mini/.test(given.json.message)], [400, true], given.text);
  // Imported: Mini's bot may be given what goes everywhere, not what's kept only here.
  const file = path.join(book.home, "export.json");
  write(file, JSON.stringify({ encrypted: false, items: [{ type: 1, name: "Shop", login: { uris: [{ uri: "https://shop.test" }], username: "me", password: "fixture-only" } }] }));
  const read = await ok(onBook("POST", "kuvo/vault/import/read", { path: file }, app));
  const imported = more => onBook("POST", "kuvo/vault/import/add", { token: read.token, ids: [read.items[0].id], who: [{ bot: "bot_far1" }], ...more }, app);
  assert.equal((await imported({ onlyHere: true })).json.code, "bot_elsewhere");
  assert.equal((await imported({ who: [{ bot: "bot_gone" }] })).json.code, "bot_gone");
  const shop = (await ok(imported())).added[0].id;
  assert.deepEqual((await grants(onBook, shop)).map(({ who }) => who.bot), ["bot_far1"]);

  // Mini off, and the MacBook started again with nobody to ask: Mini's bots are there from the first
  // look, and so is what they may use.
  await miniRuns.stop();
  await bookRuns.stop();
  const again = book.connect(await book.start().ready());
  assert.deepEqual(offered(await adding(again)).choices.map(choice => choice.id), ["bot_far2", "bot_near1", "bot_far1"]);
  const row = (await item(again)).actions.find(action => action.id === "who").form.fields.find(field => field.id === "bot-bot_far1");
  assert.deepEqual([row.title, row.value], ["Helper", "ask"]);
});

// Whatever was given can be seen and taken away, on a computer alone too.
test("a deleted bot's access is still listed, and can be removed", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const book = await computer("MacBook");
  bot(book, "bot_near1", "Helper");
  bot(book, "bot_near2", "Scout");
  const running = book.start();
  const ask = book.connect(await running.ready());
  await ok(add(ask, { name: "Deploy key", who: "some", bots: ["bot_near2"] }));
  await running.stop();
  rmSync(path.join(book.home, "bots", "bot_near2"), { recursive: true });
  const again = book.connect(await book.start().ready());
  const item = async () => (await list(again)).items.find(row => row.title === "Deploy key");
  const row = await item(), who = row.actions.find(action => action.id === "who");
  const field = who.form.fields.find(field => field.id === "bot-bot_near2");
  assert.deepEqual([field?.title, field?.value, field?.choices.map(choice => choice.id)], ["Unavailable bot", "own", ["own", "no"]]);
  await ok(again("POST", `kuvo/settings/vault/${row.id}/who`, { was: who.form.revision, values: { "bot-bot_near2": "no" } }, app));
  assert.deepEqual(await grants(again, row.id.slice("item-".length)), []);
});

// #7108: the page says each bot once. Twice the items is twice the items, whatever the bots.
test("the page has every bot once, however many items it lists", { timeout: 180000 }, async t => {
  const far = Array.from({ length: 22 }, (_, n) => `bot_faraway${String(n).padStart(2, "0")}`);
  const near = Array.from({ length: 10 }, (_, n) => `bot_nearby${String(n).padStart(2, "0")}`);
  const { onBook } = await pair(t, "MacBook", (mini, book) => {
    for (const id of far) bot(mini, id, `Name of ${id}`);
    for (const id of near) bot(book, id, `Name of ${id}`);
  }, far.length);
  const adds = async (from, to) => {
    for (let n = from; n < to; n++) await ok(add(onBook, { name: `Key ${String(n).padStart(3, "0")}`, who: n % 2 ? "nobody" : "bots" }));
  };
  const read = async () => Buffer.byteLength(JSON.stringify(await page(onBook)));
  await adds(0, 20);
  const twenty = await read();
  await adds(20, 40);
  const forty = await read();
  const each = (forty - twenty) / 20;
  t.diagnostic(`32 bots: ${twenty} bytes with 20 items, ${forty} with 40, ${Math.round(each)} an item`);
  // (With every bot in every item's form, one took more than 10,000.)
  assert.ok(each < 3500, `${each} bytes an item`);
  const text = JSON.stringify(await page(onBook));
  for (const id of [...far, ...near]) assert.equal(text.split(`Name of ${id}`).length - 1, 1, `${id} is on the page once`);
  // One given to a bot has that bot in it, and no other.
  await ok(add(onBook, { name: "For one", who: "some", bots: [far[3]] }));
  const given = await page(onBook);
  const form = given.groups.flatMap(group => group.rows).find(row => row.id === "items").items.find(row => row.title === "For one").actions.find(action => action.id === "who").form;
  assert.deepEqual(form.fields.filter(field => field.id.startsWith("bot-")).map(field => field.id), [`bot-${far[3]}`]);
});
