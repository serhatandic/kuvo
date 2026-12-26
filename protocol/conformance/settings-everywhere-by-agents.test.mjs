// An agent in a chat changes the settings of another of the person's computers, and the app's own:
// what's easy to put back at once, with a line and its Undo in the chat, the rest on a card there.
// Real: the boxes, their relay link, pages, tools, lines and cards. Stand-ins: the agent (a scripted
// Grok), the relay and the app's window (app-settings.mjs).
import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import { boxBinary, until, write } from "./adapter.mjs";
import { ASKS, SESSION, app, desk } from "./agent-desk.mjs";
import { openApp } from "./app-settings.mjs";

const NONE = "http://127.0.0.1:1";
const offline = { KUVO_TEST_MARKETPLACE_CATALOG: `${NONE}/index.json`, KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_NPM_REGISTRY: NONE };
const previous = process.env.KUVO_CONFORMANCE_BETA102_BOX_BIN;
const ok = said => { assert.equal(said.isError, false, said.text); return said.text; };
const no = said => { assert.equal(said.isError, true, said.text); return said.text; };
const rowOf = (page, id) => page.groups.flatMap(group => group.rows).find(row => row.id === id);

/** The agent's two tools, each call a turn of its own, and the lines and answers of its chat. */
function hands(d) {
  const read = async args => (await d.agent([["settings_read", args]]))[0];
  const was = async ({ computer, page, row, action }) => {
    const said = ok(await read({ ...(computer && { computer }), page, row }));
    const line = said.split("\n").find(line => line.trim().startsWith(action ? `action ${action}:` : `- ${row}:`));
    return line?.match(/ was=(\S+)/)?.[1] ?? assert.fail(said);
  };
  const change = async args => (await d.agent([["settings_change", { was: await was(args), ...args }]]))[0];
  const lines = async () => (await d.rows()).filter(row => row.type === "assistant").flatMap(row => row.content ?? []).flatMap(part => part.changed ?? []);
  const undo = id => d.call("POST", `${ASKS}/${id}`, { answer: "undo" }, app, 60000);
  return { read, was, change, lines, undo };
}

/** Studio with the chat, and Lab in its setup; `older`: Lab runs that box. */
async function two(t, { older } = {}) {
  const d = await desk(t, offline);
  const lab = await d.computer("Lab", undefined, () => offline);
  write(path.join(lab.home, "box/opencode.json"), "{}");
  const setup = (await d.call("GET", "kuvo/setup")).json;
  const invite = await d.call("POST", "kuvo/computers/add/code", {}, app);
  assert.equal(invite.status, 201, invite.text);
  await until(() => d.leases.leaseFor(setup.setup), "Studio never got the lead.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const far = {
    async start() {
      // (A released program asks the real service about a setup code: this version joined for it.)
      far.resident = lab.start(older ? boxBinary(older) : undefined);
      far.record = await far.resident.ready();
      far.ask = lab.connect(far.record);
    },
    page: async id => (await far.ask("GET", `kuvo/settings/${id}`, undefined, app)).json,
    set: async (page, row, value) => {
      const was = rowOf(await far.page(page), row).revision;
      const said = await far.ask("PATCH", `kuvo/settings/${page}`, { row, value, was }, app);
      assert.equal(said.status, 200, said.text);
    },
  };
  await far.start();
  // (On or off as the setup's list of computers has it.)
  far.available = on => until(async () => (await d.call("GET", "kuvo/marketplace", undefined, app)).json?.computers?.find(each => each.name === "Lab")?.available === on,
    `Lab never ${on ? "came" : "went"}.`, 150000);
  await far.available(true);
  return { d, lab, far, ...hands(d) };
}

test("an agent changes another computer's setting at once, and its line takes just that back there", { timeout: 300000 }, async t => {
  const { d, far, read, change, lines, undo } = await two(t);
  assert.match(ok(await read({ computer: "Lab", page: "accounts" })), /Lab/);
  const said = ok(await change({ computer: "Lab", page: "new-sessions", row: "branch-prefix", value: "lab/" }));
  assert.match(said, /^Sessions › Branch names start with: it was "kuvo\/", and is now "lab\/"\./);
  assert.equal(rowOf(await far.page("new-sessions"), "branch-prefix").value, "lab/");
  const [line] = await lines();
  assert.deepEqual([line.title, line.undo], ["Sessions › Branch names start with", "Undo"], JSON.stringify(line));
  assert.match(line.words, /^Changed to lab\//);
  assert.deepEqual(await d.cards(), [], "Nothing was asked.");
  assert.equal((await undo(line.id)).status, 200);
  assert.equal(rowOf(await far.page("new-sessions"), "branch-prefix").value, "kuvo/");
  await d.record("");

  // Changed there since, it stays as the person has it.
  ok(await change({ computer: "Lab", page: "new-sessions", row: "branch-prefix", value: "lab/" }));
  await far.set("new-sessions", "branch-prefix", "mine/");
  const late = await undo((await lines()).at(-1).id);
  assert.equal(late.status, 409, late.text);
  assert.equal(rowOf(await far.page("new-sessions"), "branch-prefix").value, "mine/");
});

test("a change on this computer has its line and Undo in the chat too, one for each", { timeout: 120000 }, async t => {
  const d = await desk(t, offline);
  const { change, lines, undo } = hands(d);
  const value = async (page, id) => rowOf((await d.call("GET", `kuvo/settings/${page}`, undefined, app)).json, id).value;
  const wide = await value("activity", "activity-outputs");
  ok(await change({ page: "new-sessions", row: "branch-prefix", value: "mira/" }));
  ok(await change({ page: "activity", row: "activity-outputs", value: !wide }));
  const [branch, outputs, ...more] = await lines();
  assert.deepEqual(more, []);
  assert.deepEqual([branch.title, branch.undo, outputs.undo], ["Sessions › Branch names start with", "Undo", "Undo"]);
  assert.match(branch.words, /^Changed to mira\//);
  assert.match(outputs.words, wide ? /^Turned off/ : /^Turned on/);
  const back = await undo(branch.id);
  assert.equal(back.status, 200, back.text);
  assert.deepEqual([await value("new-sessions", "branch-prefix"), await value("activity", "activity-outputs")], ["kuvo/", !wide]);
});

test("what's the person's to decide on another computer waits on a card here, as that computer has it", { timeout: 420000 }, async t => {
  const { d, far, read, change, was } = await two(t);
  const start = async () => rowOf(await far.page("storage"), "worktrees-folder").value;
  const before = await start();
  const ask = { computer: "Lab", page: "storage", row: "worktrees-folder", value: path.join(path.dirname(d.box.home), "elsewhere") };
  assert.match(ok(await change(ask)), /on Lab is for the user to decide: asked them, on a card in this conversation/);
  let card = await d.card();
  assert.match(JSON.stringify([card.shown, card.proposal.line]), /Lab/);
  assert.equal(await start(), before, "Asking changes nothing.");

  // Changed on Lab meanwhile: the yes was to something else, so the card says how it is now.
  const mine = path.join(path.dirname(d.box.home), "mine");
  await far.set("storage", "worktrees-folder", mine);
  const late = await d.answer(card, { answer: "once", version: card.proposal.version });
  assert.equal(late.status, 409, late.text);
  assert.match(late.text, /changed on Lab/);
  assert.equal(await start(), mine);
  card = await d.card();
  assert.match(card.proposal.changes[0].was, /mine$/);

  // The person set it there themselves meanwhile: that's said, and the card is still there for when it isn't so.
  await far.set("storage", "worktrees-folder", ask.value);
  const already = await d.answer(card, { answer: "once", version: card.proposal.version });
  assert.equal(already.status, 409, already.text);
  assert.match(already.text, /Lab: It’s already set that way/);
  await far.set("storage", "worktrees-folder", mine);
  card = await d.card();
  assert.equal(card.proposal.accept, "Change", JSON.stringify(card.proposal));

  // Lab goes: the card waits, and what's asked now is refused with nothing kept.
  await far.resident.stop();
  await far.available(false);
  card = await until(async () => { const card = await d.card(); return card.proposal.holds && card; }, "The card never waited.", 30000);
  assert.equal(card.proposal.holds, "Lab can’t be reached now");
  assert.equal((await d.answer(card, { answer: "once", version: card.proposal.version })).status, 409);
  assert.match(no(await read({ computer: "Lab", page: "browser" })), /Lab/);
  assert.equal((await d.cards()).length, 1);
  await far.start();
  await far.available(true);
  card = await until(async () => { const card = await d.card(); return !card.proposal.holds && card; }, "The card kept waiting.", 30000);
  const yes = await d.answer(card, { answer: "once", version: card.proposal.version });
  assert.equal(yes.status, 200, yes.text);
  assert.equal(await start(), ask.value);
  assert.match((await d.record("")).line ?? "", /Lab/);

  // What only the person does, there as here, whoever's asked.
  for (const [page, row] of [["permissions", "start"], ["computer", "other-computers"]]) {
    const revision = await was({ page, row }).catch(() => "any");
    assert.match(no((await d.agent([["settings_change", { computer: "Lab", page, row, value: "x", was: revision }]]))[0]), /person/i);
  }
  assert.deepEqual(await d.cards(), []);

  // Lab takes no work from the others: that's said, with where it's allowed; its app still hears.
  const allowed = rowOf(await far.page("computer"), "other-computers");
  await far.set("computer", "other-computers", allowed.choices ? allowed.choices.find(each => each.id !== allowed.value).id : false);
  assert.match(no(await read({ computer: "Lab", page: "browser" })), /Lab doesn't take work from your other computers.*Settings › Lab/);
  const window = await openApp(t, far.record);
  assert.match(ok(await read({ computer: "Lab", page: "app" })), /text-size: Text size/);
  ok(await change({ computer: "Lab", page: "app", row: "text-size", value: "large" }));
  assert.equal(window.row("text-size").value, "large");
});

test("a computer whose Kuvo is older says that it needs its update, and nothing is asked", { timeout: 300000, skip: !previous && "Supply 0.8.0-beta.102's executable in KUVO_CONFORMANCE_BETA102_BOX_BIN." }, async t => {
  const { d, read } = await two(t, { older: previous });
  const older = "Lab needs a newer version of Kuvo for this. It updates by itself.";
  const said = await until(async () => { const said = await read({ computer: "Lab", page: "browser" }); return said.text === older && said; }, "It never said so.", 60000);
  no(said);
  for (const page of ["browser", "app"]) assert.equal(no((await d.agent([["settings_change", { computer: "Lab", page, row: "x", value: true, was: "x" }]]))[0]), older);
  assert.deepEqual(await d.cards(), []);
});

test("an agent changes how the app looks and sounds, each with its line, and Undo puts back what came with it", { timeout: 240000 }, async t => {
  const d = await desk(t, offline);
  const { read, change, was, lines, undo } = hands(d);
  assert.match(no(await read({ page: "app" })), /app isn't open on any computer.*Nothing is kept for later/);
  const window = await openApp(t, d.reached());
  const page = await until(async () => { const said = await read({ page: "app" }); return !said.isError && said.text; }, "The app never said its settings.", 20000);
  assert.match(page, /- text-size: Text size = .*\[you can\] was=/);
  assert.ok(!page.includes("share-usage"), "What this Kuvo doesn't know isn't offered.");
  assert.match(ok(await read({ find: "text size" })), /page app: General › Text size/);

  // Several in one request: a line each, together.
  const asks = [["text-size", "larger"], ["sound", false], ["notify-bots", false]];
  const calls = [];
  for (const [row, value] of asks) calls.push(["settings_change", { page: "app", row, value, was: await was({ page: "app", row }) }]);
  (await d.agent(calls)).forEach(ok);
  assert.deepEqual((await lines()).map(line => [line.title, line.words, line.undo]), [
    ["General › Text size", "Changed to Larger on Studio", "Undo"], ["Notifications › Play a sound", "Turned off on Studio", "Undo"], ["Notifications › A bot or group chat writes", "Turned off on Studio", "Undo"],
  ]);
  assert.deepEqual(asks.map(([row]) => window.row(row).value), asks.map(([, value]) => value));

  // A dark theme picked while it's light turns the app dark; Undo is light again, with the theme from before.
  assert.match(ok(await change({ page: "app", row: "theme-dark", value: "dusk" })), /With it, General › Light or dark is now/);
  assert.deepEqual([window.row("theme-dark").value, window.row("theme").value], ["dusk", "dark"]);
  const back = await undo((await lines()).at(-1).id);
  assert.equal(back.status, 200, back.text);
  assert.deepEqual([window.row("theme-dark").value, window.row("theme").value], ["kuvo-dark", "light"]);

  // Changed by the person since: it stays, and the line can't undo it.
  await window.set("text-size", "small");
  assert.equal((await undo((await lines())[0].id)).status, 409);
  assert.equal(window.row("text-size").value, "small");
  for (const [row, value, why] of [["text-size", "huge", /Pick one of its choices/], ["share-usage", false, /Only the person/]]) {
    assert.match(no((await d.agent([["settings_change", { page: "app", row, value, was: row === "share-usage" ? "x" : await was({ page: "app", row }) }]]))[0]), why);
  }
  const wished = window.wishes.length;
  window.close();
  await until(async () => (await read({ page: "app" })).isError, "The closed app still counted as open.", 20000);
  const closed = await undo((await lines())[1].id);
  assert.equal(closed.status, 409, closed.text);
  assert.match(closed.text, /isn’t open on Studio/);
  assert.equal(window.wishes.length, wished);
  assert.deepEqual(await d.cards(), []);
});

test("the app meant is the one where the person is; at two, the agent asks by the computers' names", { timeout: 300000 }, async t => {
  const { d, far, read, change, lines, undo } = await two(t);
  const lab = await openApp(t, far.record, { at: "here" });
  const studio = await openApp(t, d.reached(), { at: "away" });
  await until(async () => /The app on Lab/.test((await read({ page: "app" })).text), "It never heard that the person is at Lab.", 60000);
  ok(await change({ page: "app", row: "text-size", value: "large" }));
  assert.deepEqual([lab.row("text-size").value, studio.row("text-size").value], ["large", "default"]);
  const [line] = await lines();
  assert.equal(line.words, "Changed to Large on Lab");
  assert.equal((await undo(line.id)).status, 200);
  assert.equal(lab.row("text-size").value, "default");

  studio.close();
  const again = await openApp(t, d.reached(), { id: "again", at: "here" });
  const both = await until(async () => { const said = await read({ page: "app" }); return said.isError && said.text; }, "It took one of the two.", 60000);
  assert.match(both, /The user is at (Studio and Lab|Lab and Studio)\..*ask them in plain words/);
  ok(await change({ computer: "Studio", page: "app", row: "sound", value: false }));
  assert.deepEqual([lab.row("sound").value, again.row("sound").value], [true, false]);
});
