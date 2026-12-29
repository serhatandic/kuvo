// Search real resident routes over coding agents' conversations (the scripted Antigravity's, `acp.mjs`),
// with parent and subagent transcripts.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { request, until } from "./adapter.mjs";
import { bench, namedBeta } from "./bench.mjs";
import { rentedSandbox } from "./rented-sandbox.mjs";
import { readSetup } from "./setup-store.mjs";
import { savedChanges } from "./queue-store.mjs";

const headers = { "x-kuvo-from": "app" };
const ids = rows => rows.map(row => row.session);
const indexed = here => path.join(here.home, "search-index", "conversations.sqlite");
/** What the computer keeps for its search: each conversation's text, by ID. */
function kept(here) {
  const db = new DatabaseSync(indexed(here), { readOnly: true });
  try {
    return Object.fromEntries(db.prepare("SELECT session, text FROM conversation JOIN words USING (n)").all().map(row => [row.session, row.text]));
  } finally { db.close(); }
}
/** A finished step, as an agent's reply keeps it. */
const tool = (id, name, input) => ({ type: "tool", id, name, state: { status: "completed", input, content: [] } });

test("search finds a subagent transcript under its conversation, reuses what it kept and reads a new turn", { timeout: 45000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("engine-search");
  const top = "ses_search", child = "ses_matchingChild", hidden = "ses_hidden";
  here.agents.seed(top, { title: "Main", directory: here.home });
  here.agents.seed(child, { title: "Child", directory: here.home, parent: top, messages: [{ type: "user", text: "The **Résumé** was refreshed." }] });
  here.agents.seed(hidden, { title: "Internal", directory: here.home, metadata: { kuvo: { engineFor: top } }, messages: [{ type: "user", text: "Résumé in a hidden turn." }] });
  const record = await here.start().ready();
  const route = "kuvo/search?q=resume";
  const result = await request(record, "GET", route, undefined, headers);
  assert.equal(result.status, 200, result.text);
  assert.deepEqual(result.json.results.map(row => [row.session, row.info.id, row.info.title, row.subagent?.id, row.snippet]), [
    [top, top, "Main", child, "The Résumé was refreshed."],
  ]);
  assert.deepEqual(kept(here), { [top]: "", [child]: "The **Résumé** was refreshed." });
  const repeated = await request(record, "GET", route, undefined, headers);
  assert.deepEqual(repeated.json.results.map(row => [row.session, row.subagent?.id, row.snippet]), [[top, child, "The Résumé was refreshed."]]);
  // A turn on the conversation since: what it said is read, and found.
  here.agents.script("Look again", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Found the Zircon notes." } } }]);
  const sent = await request(record, "POST", `kuvo/sessions/${top}/send`, { id: "msg_lookAgain", words: "Look again", delivery: "steer" }, headers);
  assert.equal(sent.status, 200, sent.text);
  const zircon = await until(async () => {
    const found = await request(record, "GET", "kuvo/search?q=zircon", undefined, headers);
    return found.json?.results?.length && found.json.results;
  }, "The conversation's new turn was never found.", 20000, 100);
  assert.deepEqual(zircon.map(row => [row.session, row.subagent?.id, row.snippet]), [[top, undefined, "Found the Zircon notes."]]);
  assert.equal(kept(here)[child], "The **Résumé** was refreshed.");
});

test("search prefers conversation words and forgets a deleted conversation's kept text", { timeout: 45000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("search-history");
  const at = { directory: here.home };
  here.agents.seed("ses_newest", { ...at, title: "Archived", updated: 9, metadata: { "kuvo.archived": true }, messages: [
    { type: "assistant", content: [
      tool("call_find", "bash", { command: "find Quartz in the build log" }),
      { type: "text", text: "Our Quartz result was accepted." },
    ] },
  ] });
  here.agents.seed("ses_older", { ...at, title: "Open", updated: 2, messages: [
    { type: "assistant", content: [
      tool("call_read", "read", { filePath: path.join(here.home, "Sources", "relevant.swift") }),
      { type: "text", text: "An earlier Quartz result." },
    ] },
  ] });
  here.agents.seed("ses_reviewPart", { ...at, parent: "ses_newest", metadata: { kuvo: { reviewPart: true } }, messages: [{ type: "user", text: "UnlistedReviewText" }] });
  here.agents.seed("ses_seat", { ...at, metadata: { kuvo: { seat: "grp_test" } }, messages: [{ type: "user", text: "A HiddenQuartz result." }] });
  here.agents.seed("ses_turn", { ...at, metadata: { kuvo: { engineFor: "ses_newest" } }, messages: [{ type: "user", text: "A HiddenQuartz result." }] });
  here.agents.seed("ses_seatChild", { ...at, parent: "ses_seat", messages: [{ type: "user", text: "A HiddenQuartz result." }] });
  here.agents.seed("ses_turnChild", { ...at, parent: "ses_turn", messages: [{ type: "user", text: "A HiddenQuartz result." }] });
  here.agents.seed("ses_widget", { ...at, messages: [
    { type: "user", text: "Pick the left one.\n\n<from-widget>\nThe user sent this from a widget shown in this conversation (show_widget), titled:\nChooseAmber\n</from-widget>" },
    { type: "user", text: "[Session started] The build began without you.", metadata: { kuvo: { note: { from: "Its sessions" } } } },
  ] });
  const record = await here.start().ready();
  const search = (q, limit) => request(record, "GET", "kuvo/search?" + new URLSearchParams({ q, ...(limit ? { limit } : {}) }), undefined, headers);
  const found = await search("quartz");
  assert.equal(found.status, 200, found.text);
  assert.deepEqual(found.json.results.map(row => [row.session, row.snippet]),
    [["ses_newest", "Our Quartz result was accepted."], ["ses_older", "An earlier Quartz result."]]);
  assert.deepEqual((await search("UnlistedReviewText")).json.results, []);
  for (const hidden of ["HiddenQuartz", "ChooseAmber", "show_widget", "build began"]) {
    assert.deepEqual((await search(hidden)).json.results, [], hidden);
  }
  assert.deepEqual(ids((await search("pick the left one")).json.results), ["ses_widget"]);
  assert.deepEqual(ids((await search("quartz", "1")).json.results), ["ses_newest"]);
  assert.equal((await search("")).status, 400);
  for (const label of ["You", "Agent", "Asked", "Read"]) assert.deepEqual((await search(label)).json.results, [], label);
  assert.deepEqual(ids((await search("relevant.swift")).json.results), ["ses_older"]);
  const raw = () => ["", "-wal"].map(end => indexed(here) + end).filter(file => fs.existsSync(file)).map(file => fs.readFileSync(file, "latin1")).join("");
  assert.ok(kept(here).ses_newest && raw().includes("Our Quartz result"));
  const deleted = await request(record, "DELETE", "kuvo/sessions/ses_newest", undefined, headers);
  assert.ok(deleted.status < 300, deleted.text);
  assert.deepEqual(ids((await search("quartz")).json.results), ["ses_older"]);
  await until(() => !raw().includes("Our Quartz result"), "The deleted conversation's words stayed in what the search keeps.", 5000, 50);
  assert.ok(!("ses_newest" in kept(here)) && kept(here).ses_older);
});

test("search reaches the oldest conversation and keeps conversation words ahead of tool history", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("search-paged");
  const id = "ses_page129";
  const sentence = "Step 4 of 5. Change src/timer.js so the countdown pauses when the window loses focus, then run the tests again and tell me what failed.";
  for (let at = 0; at < 129; at++) here.agents.seed("ses_page" + at, { updated: 1000 - at, title: "Page " + at, directory: here.home });
  const tools = Array.from({ length: 50 }, (_, at) => tool(`call_${at}`, "bash", { command: `run ${at} ` + "x".repeat(10_000) }));
  here.agents.seed(id, { updated: 1000 - 129, title: "Page 129", directory: here.home, messages: [
    { type: "assistant", content: [{ type: "text", text: "Deploy to İstanbul, then 한국어 검색 and the café ☕" }] },
    ...Array.from({ length: 445 }, (_, at) => ({ type: "assistant", content: [{ type: "text", text: "Turn " + at }] })),
    { type: "assistant", content: tools },
    { type: "user", text: sentence },
  ] });
  const record = await here.start().ready();
  // (Asked again until it's complete, as the app does: reading them all may take longer than one ask has.)
  const search = q => until(async () => {
    const answer = await request(record, "GET", "kuvo/search?" + new URLSearchParams({ q }), undefined, headers);
    return !answer.json?.incomplete && answer;
  }, `The search for ${q} never was complete.`);
  const found = await search("timer");
  assert.equal(found.status, 200, found.text);
  assert.equal(found.json.results[0].session, id);
  assert.equal(found.json.results[0].info.title, "Page 129");
  const snippet = found.json.results[0].snippet;
  assert.ok(snippet.startsWith("…") && snippet.endsWith("…"), snippet);
  assert.ok(snippet.includes("src/timer.js"));
  for (const word of snippet.replaceAll("…", "").split(" ")) assert.ok(sentence.split(" ").includes(word), word);
  for (const word of ["istanbul", "검색", "CAFE", "☕"]) {
    const result = await search(word);
    assert.deepEqual(ids(result.json.results), [id], word);
  }
  const retained = { text: kept(here)[id] };
  assert.ok(retained.text.length <= 400_000);
  // (What was said, oldest first and the latest last, then the steps, in the room it leaves.)
  const said = retained.text.indexOf(sentence);
  assert.ok(said > 0 && retained.text.startsWith("Deploy to İstanbul"), retained.text.slice(0, 300));
  assert.ok(retained.text.indexOf("\n\nrun ") > said, "The tool history came before what was said.");
});

test("setup search merges two residents, keeps the latest duplicate, and reports an unavailable reader", { timeout: 90000 }, async t => {
  const { computer, leases, relay } = await bench(t, { agents: true });
  const first = await computer("Search Main");
  const second = await computer("Search Member");
  const marker = "SearchFixtureFossil";
  const names = ["ses_searchLocal", "ses_searchRemote", "ses_searchDuplicate"];
  const add = (here, id, updated, text, metadata) =>
    here.agents.seed(id, { directory: here.home, updated, metadata, messages: [{ id: "msg_searchExample", type: "user", text }] });
  add(first, names[0], 7, `Here: ${marker}.`);
  add(first, names[2], 8, `Older: ${marker}.`);
  const main = first.connect(await first.start().ready());
  assert.ok((await main("GET", "kuvo/info")).json.features.includes("search.setup"));
  const setup = await main("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const primaryKey = setup.json.you.key;
  const invitation = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invitation.status, 201, invitation.text);
  await until(() => leases.leaseFor(setup.json.setup), "The searching computer did not claim its setup.");
  const joined = await second.join(invitation.json.code);
  assert.equal(joined.code, 0, joined.log);
  // (Its conversations once it joined: a computer with conversations of its own can't join.)
  const large = "different computer ".repeat(4500);
  add(second, names[1], 6, "Ask the child.", { kept: large });
  second.agents.seed("ses_remoteChild", {
    directory: second.home, parent: names[1], updated: 6, title: "Remote child",
    messages: [{ type: "user", text: `Remote: ${marker}.` }],
  });
  add(second, names[2], 10, `Newer: ${marker}.`);
  const member = second.connect(await second.start().ready());
  const memberSetup = await member("GET", "kuvo/setup");
  assert.equal(memberSetup.status, 200, memberSetup.text);
  const secondKey = memberSetup.json.you.key;
  const route = `kuvo/setup/search?q=${marker}`;
  const firstRead = relay.delivered.length;
  const merged = await until(async () => {
    const response = await main("GET", route);
    return response.json?.results?.length === 3 && response;
  }, "The local and multipart remote search answers did not merge.", 40000, 100);
  assert.deepEqual(merged.json.results.map(row => [row.session, row.computer.id]), [
    [names[2], secondKey], [names[0], primaryKey], [names[1], secondKey],
  ]);
  assert.equal(merged.json.results[0].snippet, `Newer: ${marker}.`);
  assert.equal(merged.json.results[2].info.metadata.kept, large);
  assert.equal(merged.json.results[2].subagent.id, "ses_remoteChild");
  assert.deepEqual(merged.json.awayComputers, []);
  assert.deepEqual(merged.json.unavailableComputers, []);

  // A brief answer names each result as the merged list does, and leaves the rest of its header where it is.
  const sent = async path => {
    const from = relay.delivered.length;
    const answer = await main("GET", path);
    assert.equal(answer.status, 200, answer.text);
    return [answer, relay.delivered.slice(from).reduce((bytes, row) => bytes + row.payload.length, 0)];
  };
  const [full, whole] = await sent(route);
  const [brief, few] = await sent(route + "&brief=1");
  const header = ({ id, title, time }) => ({ id, title, time: { updated: time.updated } });
  const matches = answer => answer.json.results.map(row => [row.session, row.snippet]);
  assert.deepEqual(matches(brief), matches(merged));
  assert.deepEqual(brief.json, {
    ...full.json,
    results: full.json.results.map(({ info, subagent, ...result }) => ({
      ...result, info: header(info), ...(subagent && { subagent: header(subagent) }),
    })),
  });
  t.diagnostic(`One search of one other computer, two results: ${few} bytes brief, ${whole} whole.`);

  assert.deepEqual(ids((await main("GET", route + "&limit=1")).json.results), [names[2]]);
  assert.deepEqual(ids((await main("GET", `kuvo/search?q=${marker}`)).json.results), [names[2], names[0]]);
  assert.equal((await main("GET", "kuvo/setup/search?q=" + "x".repeat(513))).status, 400);
  add(first, names[1], 50, `Stale local copy: ${marker}.`);
  fs.mkdirSync(path.join(first.home, "run/moves"), { recursive: true });
  fs.writeFileSync(path.join(first.home, "run/moves/moved.json"), JSON.stringify([
    { session: names[1], key: secondKey, at: Date.now(), formatVersion: 0 },
  ]));
  const moved = await main("GET", route);
  assert.deepEqual(moved.json.results.map(row => [row.session, row.computer.id]), [
    [names[2], secondKey], [names[0], primaryKey], [names[1], secondKey],
  ]);

  // Only the read's relay frames are failed. An ordinary peer announcement
  // could legitimately change reach and would make this assertion ambiguous.
  const fence = Buffer.from("kuvo-fence:");
  const isFence = bytes => bytes.subarray(0, fence.length).equals(fence);
  const echoes = relay.delivered.slice(firstRead).filter(row => row.from.equals(row.to) && isFence(row.payload));
  const source = echoes[0].from;
  const destination = echoes.find(row => !row.from.equals(source)).from;
  let inRead = false;
  const watchRead = relay.intercept(source, source, ({ payload }) => {
    if (isFence(payload)) inRead = !inRead;
    return false;
  });
  const quietOnly = relay.intercept(source, destination, () => !inRead);
  const reconnect = relay.disconnect(destination);
  const reach = path.join(first.home, "run/peer-reach.json");
  const kept = () => fs.existsSync(reach) ? fs.readFileSync(reach, "utf8") : null;
  const beforeReach = kept();
  try {
    const lost = await main("GET", route);
    assert.deepEqual(lost.json.unavailableComputers.map(computer => computer.id), [secondKey]);
    assert.deepEqual(lost.json.awayComputers, []);
    assert.deepEqual(lost.json.results.map(row => row.computer.id), [primaryKey, primaryKey]);
    assert.equal(kept(), beforeReach);
  } finally {
    watchRead();
    quietOnly();
    reconnect();
  }
  for (const here of [first, second]) {
    const root = path.join(here.home, "run/work-queue"), spool = path.join(root, "forward");
    assert.deepEqual([savedChanges(root, "forward"), fs.existsSync(spool) ? fs.readdirSync(spool) : []], [[], []]);
  }
});

test("Work Queue items are found by number, title and words from this computer's own copy, and nothing is asked of another", { timeout: 90000 }, async t => {
  const { computer, leases, relay } = await bench(t, { agents: true });
  const first = await computer("Find Main");
  const second = await computer("Find Member");
  const main = first.connect(await first.start().ready());
  assert.ok((await main("GET", "kuvo/info")).json.features.includes("search.names"));
  const setup = await main("GET", "kuvo/setup");
  const invitation = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its setup.");
  const joined = await second.join(invitation.json.code);
  assert.equal(joined.code, 0, joined.log);
  await second.start().ready();

  const app = { "x-kuvo-from": "app" };
  const add = async (operation, fields) => {
    const answer = await main("POST", "kuvo/work-queue/items", { operation, ...fields }, app);
    assert.equal(answer.status, 200, answer.text);
    return until(async () => (await main("GET", "kuvo/work-queue/items/" + answer.json.item.id)).json.item.number && answer.json.item.id, "An item has no number.", 25000);
  };
  const titled = await add("find-title", { title: "Reword the fossil page" });
  const said = await add("find-said", { title: "Tidy the museum", body: "Start with the **Fossil** room, then the hall." });
  const waiting = await add("find-waits", { title: "Which hall first?", status: "needs-you" });
  const numbers = Object.fromEntries(await Promise.all([titled, said, waiting].map(async id => [id, (await main("GET", "kuvo/work-queue/items/" + id)).json.item.number])));
  const find = async query => {
    const answer = await main("GET", "kuvo/setup/find?" + new URLSearchParams(query));
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const found = await find({ q: "FOSSIL" });
  assert.deepEqual(found.items, [
    { id: titled, number: numbers[titled], title: "Reword the fossil page" },
    { id: said, number: numbers[said], title: "Tidy the museum", line: "Start with the Fossil room, then the hall." },
  ]);
  assert.equal(found.itemsFound, 2);

  // By its number: that item first, never one that only mentions it.
  await add("find-mentions", { title: "After #" + numbers[titled], body: "See #" + numbers[titled] + "." });
  assert.equal((await find({ q: "#" + numbers[titled] })).items[0].id, titled);
  assert.ok(!(await find({ q: "#" + numbers[titled] })).items.some(item => item.title.startsWith("After")));
  assert.equal((await find({ q: String(numbers[titled]) })).items[0].id, titled);

  // Nothing typed: what waits, and the items where the person was.
  const start = await find({ ids: [said, "wqi_never"].join() });
  assert.deepEqual(start.items.map(item => item.id), [waiting]);
  assert.deepEqual(start.places.map(item => item.id), [said]);

  const removed = await main("DELETE", "kuvo/work-queue/items/" + titled, undefined, app);
  assert.ok(removed.status < 300, removed.text);
  assert.ok(!(await find({ q: "fossil" })).items.some(item => item.id === titled));
  // (Nothing was asked of the other computer: a relay cut off changes no answer.)
  const before = relay.delivered.length;
  await find({ q: "fossil" });
  const during = relay.delivered.slice(before).filter(row => row.payload.subarray(0, 11).equals(Buffer.from("kuvo-fence:")));
  assert.deepEqual(during, []);
});

// Real residents, membership, indexing, encrypted peer mail and setup search. Only the rental
// service, agents and relay stand in. Stopping the guest does not give it a last chance to sync.

async function rentalSearch(t, { begin = true, holderBinary, guestBinary } = {}) {
  const sandbox = await rentedSandbox(t);
  const { computer, leases, relay } = await bench(t, { agents: true, handover: true, presenceEvents: true });
  const personal = name => computer(name, holderBinary, () => sandbox.mainEnv);
  const desk = await personal("Desk");
  const guest = await computer("Guest", guestBinary, () => sandbox.guestEnv, { canonical: true });
  const start = async box => {
    box.process = box.start();
    box.ask = box.connect(await box.process.ready());
    box.key = (await box.ask("GET", "kuvo/setup")).json.you.key;
  };
  await start(desk);
  await sandbox.rent(desk.ask);
  const joined = await guest.command(["install", "--rental-join"]);
  assert.equal(joined.code, 0, joined.log);
  const key = sandbox.rental.key;
  sandbox.service.ready(key);
  const plan = async (asleep, owner = desk) => {
    sandbox.service.setSleeping(asleep);
    const reply = await owner.ask("GET", "kuvo/account/subscriptions", undefined, headers);
    assert.equal(reply.status, 200, reply.text);
  };
  await plan(false);
  const file = box => path.join(box.home, "search-index", "sandbox-" + key + ".sqlite");
  const count = box => {
    if (!fs.existsSync(file(box))) return;
    const db = new DatabaseSync(file(box), { readOnly: true });
    try {
      return db.prepare("SELECT count(*) AS n FROM conversation WHERE EXISTS (SELECT 1 FROM receipt WHERE complete=1)").get().n;
    } catch { return; } finally { db.close(); }
  };
  const seed = (id, updated, parent) => guest.agents.seed("ses_" + id, {
    updated, parent, title: id, messages: [{ type: "user", text: "Café " + id + " searchFixture" + id }],
  });
  seed("one", 9);
  seed("two", 5);
  seed("three", 7);
  seed("child", 10, "ses_one");
  const search = async (box, words = "cafe") => (await box.ask("GET", "kuvo/setup/search?brief=1&q=" + words)).json;
  const copied = async (box, n) => until(() => count(box) === n, "The settled copy is missing or incomplete.", 60000, 100);
  const stop = async (owner = desk) => {
    await guest.process.stop();
    await plan(true, owner);
    await until(async () => (await owner.ask("GET", "kuvo/computers")).json.computers
      .some(row => row.key === key && row.sandbox?.standby), "The guest never reached standby.", 45000, 100);
  };
  const remove = async id => {
    const reply = await guest.ask("DELETE", "kuvo/sessions/ses_" + id, undefined, headers);
    assert.ok(reply.status < 300, reply.status);
  };
  const end = async () => {
    sandbox.service.endRental();
    await plan(false);
  };
  const setup = { desk, guest, leases, relay, start, file, search, copied, stop, remove, personal, plan, end };
  if (!begin) return setup;
  await start(guest);
  const awake = await until(async () => {
    const found = await search(desk);
    return found?.results?.length === 3 && found;
  }, "The guest did not answer live Search.", 40000, 100);
  assert.deepEqual(ids(awake.results), ["ses_one", "ses_three", "ses_two"]);
  const child = await search(desk, "searchFixturechild");
  assert.equal(child.results[0].subagent.id, "ses_child");
  return { ...setup, awake, child };
}

const beta105 = namedBeta("KUVO_CONFORMANCE_BETA105_BOX_BIN", { debug: true });
for (const older of ["holder", "sandbox"]) {
  test(`Search with beta 105 as the ${older} uses live answers only`, {
    timeout: 90000, skip: beta105.skip,
  }, async t => {
    const previous = await beta105.load();
    const { desk, guest, file, search, stop, leases } = await rentalSearch(t,
      older === "holder" ? { holderBinary: previous } : { guestBinary: previous });
    await stop();
    const found = await search(desk);
    assert.deepEqual(found.results, []);
    assert.equal(found.searchNotes, undefined);
    assert.deepEqual([...found.awayComputers, ...found.unavailableComputers].map(row => row.id), [guest.key]);
    assert.ok(!fs.existsSync(file(desk)));
    assert.equal(leases.wakes, 0);
    await desk.process.stop();
    for (const box of [guest, desk]) {
      assert.ok(!/panicked at|\berror\b|refused write|couldn.t .*search/i.test(box.process.log()), "Unexpected resident error");
    }
  });
}

test("Search finds a sleeping sandbox without waking it and loses deleted words even after the holder was off", { timeout: 240000 }, async t => {
  const { desk, guest, leases, start, file, search, awake, child, copied, stop, remove, plan, end } = await rentalSearch(t);
  await copied(desk, 4);
  const raw = () => ["", "-wal"].map(end => file(desk) + end).filter(fs.existsSync).map(name => fs.readFileSync(name, "latin1")).join("");
  assert.ok(raw().includes("searchFixturetwo"));
  // The log is emptied right after the deletion is saved, so the row can be gone a moment before its words are.
  const forgotten = word => until(() => !raw().includes(word), word + " is still in the search file.", 10000, 100);
  if (process.platform !== "win32") assert.equal(fs.statSync(file(desk)).mode & 0o077, 0);
  await stop();
  assert.deepEqual(await search(desk), awake);
  assert.deepEqual(await search(desk, "searchFixturechild"), child);
  assert.equal(leases.wakes, 0);
  // A conversation can disappear while the process is stopped, without a live deletion event.
  fs.renameSync(path.join(guest.home, "agents/sessions/ses_child"), path.join(guest.home, "deleted-fixture"));
  await plan(false);
  await start(guest);
  await copied(desk, 3);
  await forgotten("searchFixturechild");
  await remove("two");
  await copied(desk, 2);
  await forgotten("searchFixturetwo");
  await desk.process.stop();
  await remove("three");
  await start(desk);
  await copied(desk, 1);
  await forgotten("searchFixturethree");
  await stop();
  assert.deepEqual(ids((await search(desk)).results), ["ses_one"]);
  await desk.process.stop();
  fs.writeFileSync(file(desk), "damaged");
  await start(desk);
  await plan(true);
  const partial = await until(async () => {
    const answer = await search(desk);
    return answer?.searchNotes?.some(note => note.includes("asleep")) && answer;
  }, "The missing copy wasn't reported.", 30000, 100);
  assert.deepEqual(partial.results, []);
  assert.deepEqual(partial.unavailableComputers, []);
  assert.equal(leases.wakes, 0);
  await plan(false);
  await start(guest);
  await copied(desk, 1);
  assert.deepEqual(ids((await search(desk)).results), ["ses_one"]);
  await stop();
  const [hit] = (await search(desk)).results;
  assert.equal(leases.wakes, 0);
  // A restored follow is passive even when no copy has arrived.
  const page = await desk.ask("GET", `kuvo/peer-session/${hit.computer.id}/${hit.session}/messages?limit=10`, undefined, headers, 30000);
  assert.equal(page.json.away.missing, true, page.text);
  assert.equal(leases.wakes, 0);
  const explicit = await desk.ask("POST", `kuvo/computers/${hit.computer.id}/connect?wait=work`, {}, headers, 30000);
  assert.equal(explicit.json.reason, "wakeFailed", explicit.text);
  assert.equal(leases.wakes, 1);
  await end();
  await until(() => !fs.existsSync(file(desk)), "The search file outlived the rental.", 30000, 100);
});

test("Search uses one copy across a change of main and says when its holder is off", { timeout: 210000 }, async t => {
  const { desk, guest, leases, start, file, search, awake, copied, stop, personal, plan } = await rentalSearch(t);
  await copied(desk, 4);
  const next = await personal("Lab");
  const mac = { "x-kuvo-from": "mac" };
  const invite = await desk.ask("POST", "kuvo/computers/add/code", {}, mac);
  assert.equal(invite.status, 201);
  const joined = await next.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  await start(next);
  await until(async () => (await search(next))?.results?.length === 3, "Lab does not know the rental.", 40000, 100);
  const { epoch } = (await desk.ask("GET", "kuvo/setup")).json;
  await until(() => readSetup(path.join(next.home, "run/link.json")).leadership?.[epoch], "Lab has no leadership certificate.");
  await stop();
  const moved = await desk.ask("POST", "kuvo/setup/handover", { primary: next.key, epoch }, mac, 30000);
  assert.equal(moved.status, 202, moved.text);
  await until(async () => (await next.ask("GET", "kuvo/setup")).json.primary?.key === next.key, "Main did not change.", 40000, 100);
  // With the rental stopped there's nothing to transfer yet. Search still asks Desk.
  await until(async () => (await search(next))?.results?.length === 3, "Lost the copy during the handover.", 30000, 100);
  assert.ok(fs.existsSync(file(desk)) && !fs.existsSync(file(next)));
  // Desk can still answer /me for Lab until it sends the credential. Wait
  // for Lab's own durable session before taking Desk offline.
  const account = path.join(next.home, "run/account");
  await until(() => fs.existsSync(account) && fs.readdirSync(account).some(name => /^[\w-]{43}\.json$/.test(name)),
    "Lab didn't save its own account session.", 30000);
  const me = await next.ask("GET", "kuvo/account/me", undefined, mac);
  assert.equal(me.json?.account?.email, "test@example.invalid", me.text);
  await desk.process.stop();
  await plan(false, next);
  await start(guest);
  await copied(next, 4);
  assert.ok(fs.existsSync(file(desk)));
  await start(desk);
  await until(() => !fs.existsSync(file(desk)), "The earlier holder kept a copy.", 30000, 100);
  await stop(next);
  await until(async () => (await search(desk))?.results?.length === 3, "Lab did not answer for the sleeping sandbox.", 30000, 100);
  assert.deepEqual((await search(desk)).results, awake.results);
  await next.process.stop();
  await until(async () => (await search(desk))?.searchNotes?.some(note => note.includes("Lab")),
    "Search did not say which holder it couldn't reach.", 40000, 100);
  assert.equal(leases.wakes, 0);
});


test("A sandbox stopped during its first search copy goes on from the last committed batch", { timeout: 180000 }, async t => {
  const { desk, guest, leases, relay, start, file, search, copied, stop, plan } = await rentalSearch(t, { begin: false });
  for (let n = 0; n < 3; n++) guest.agents.seed("ses_batch" + n, {
    updated: n + 20, messages: [{ type: "user", text: "LongFixture " + "search index ".repeat(23500) }],
  });
  const boxes = readSetup(path.join(desk.home, "run/link.json")).shared.membershipAndAccess.value.boxes;
  const address = key => Buffer.from(boxes.find(box => box.key === key).address, "base64url");
  const progress = () => {
    if (!fs.existsSync(file(desk))) return 0;
    const db = new DatabaseSync(file(desk), { readOnly: true });
    try {
      return db.prepare("SELECT count(*) AS n FROM conversation").get().n;
    } catch { return 0; } finally { db.close(); }
  };
  // Drop the acknowledgement after the first transaction. Nothing can start the next batch.
  let received;
  const guestKey = boxes.find(box => box.key !== desk.key).key;
  const release = relay.intercept(address(desk.key), address(guestKey), () => {
    if (!received) received = progress();
    return received > 0;
  });
  await start(guest);
  await until(() => received, "No batch was committed.", 60000, 100);
  assert.ok(received < 7);
  await stop();
  release();
  assert.equal(progress(), received);
  const partial = await search(desk, "LongFixture");
  assert.ok(partial.searchNotes?.length && partial.results.length < 3);
  assert.equal(leases.wakes, 0);
  // Even replacing a row with the same words would fire this trigger.
  const db = new DatabaseSync(file(desk));
  try {
    db.exec("CREATE TRIGGER repeated BEFORE UPDATE ON conversation BEGIN SELECT RAISE(ABORT, 'already here'); END");
  } finally { db.close(); }
  await plan(false);
  await start(guest);
  await copied(desk, 7);
  await stop();
  const whole = await search(desk, "LongFixture");
  assert.equal(whole.searchNotes, undefined);
  assert.deepEqual(ids(whole.results), ["ses_batch2", "ses_batch1", "ses_batch0"]);
  assert.equal(leases.wakes, 0);
});
