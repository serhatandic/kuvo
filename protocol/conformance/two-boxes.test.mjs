// Two real residents share signed setup state through a local relay.
import assert from "node:assert/strict";
import { test } from "node:test";
import path from "node:path";
import zlib from "node:zlib";
import fs from "node:fs";
import { createHash } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import { queueReady, boxBinary, isolatedEnv, readJSON, relayAddress, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { hasWire, loadWire, relayDesktop } from "./paired.mjs";
import { execFileSync } from "node:child_process";
import { provider as codexProvider, seedCodexSession } from "./codex.mjs";
import { changesFiles, claudeEnvironment, result, seedSession as seedClaudeSession, streams, toolResult } from "./claude.mjs";
import { savedState, saveState } from "./queue-store.mjs";
import { savedCopy } from "./peer-copies.mjs";
import { undoNoted } from "./undo-store.mjs";

// (A container can have no number of its own, so no note.)
const numbered = process.platform !== "linux" || ["/etc/machine-id", "/var/lib/dbus/machine-id"].some(file => fs.existsSync(file) && fs.readFileSync(file, "utf8").trim());

test("each computer notes which machine it was set up on once, and joining brings no other's note", { timeout: 90000, skip: !numbered && "This machine has no number" }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const other = await computer("Lab");
  const noted = async ({ home }) => {
    const file = path.join(home, "run/set-up-on.json");
    await until(() => fs.existsSync(file), "its machine should be noted");
    if (process.platform !== "win32") assert.equal(fs.statSync(file).mode & 0o777, 0o600);
    return fs.readFileSync(file, "utf8");
  };
  const primary = main.connect(await main.start().ready());
  const mains = await noted(main);
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  let running = other.start();
  await running.ready();
  const others = await noted(other);
  // The same machine, each with its own words for it.
  assert.notEqual(others, mains);
  await running.stop();
  running = other.start();
  await running.ready();
  assert.equal(await noted(other), others);
  assert.equal(await noted(main), mains);
});

test("two computers agree on membership and a rename travels through the relay", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const other = await computer("Lab");
  const primary = main.connect(await main.start().ready());
  const original = await primary("GET", "kuvo/setup");
  assert.equal(original.status, 200);
  assert.equal(original.json.you.role, "primary");
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(original.json.setup), "The main computer did not claim a relay lease.");
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = other.connect(await other.start().ready());
  const theirs = await member("GET", "kuvo/setup");
  const ours = await primary("GET", "kuvo/setup");
  assert.equal(theirs.status, 200, theirs.text);
  assert.equal(ours.status, 200, ours.text);
  assert.equal(theirs.json.setup, original.json.setup);
  assert.equal(theirs.json.you.role, "member");
  const key = theirs.json.you.key;
  const roster = json => json.computers.map(computer => [computer.key, computer.name, computer.role]);
  const expected = [[original.json.you.key, "Studio", "primary"], [key, "Lab", "member"]];
  assert.deepEqual(roster(ours.json), expected);
  assert.deepEqual(roster(theirs.json), expected);

  const rename = await primary("PATCH", `kuvo/computers/${key}`, { name: "Workshop" }, { "x-kuvo-from": "mac" });
  assert.equal(rename.status, 200, rename.text);
  const changed = await until(async () => {
    const reply = await member("GET", "kuvo/setup");
    assert.equal(reply.status, 200, reply.text);
    return reply.json.computers.some(computer => computer.key === key && computer.name === "Workshop") && reply.json;
  }, "The member did not receive the saved computer name.", 20000);
  assert.deepEqual(roster(changed), [[original.json.you.key, "Studio", "primary"], [key, "Workshop", "member"]]);
  const observed = home => {
    try { return readJSON(path.join(home, "run", "setup-relay-lease.json")); } catch { return null; }
  };
  await until(() => observed(other.home)?.expires === leases.leaseFor(original.json.setup)?.expires,
    "The member must observe the main's authoritative lease.");
  const calls = leases.calls.length;
  // A timer can still poll after both computers have the same grant.
  await new Promise(resolve => setTimeout(resolve, 3200));
  assert.equal(leases.calls.length, calls, "A settled pair must not poll the relay between lease deadlines.");
});

test("a sandbox that joins with a name in use gets a number everywhere, and no computer is renamed to another's name", { timeout: 120000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const join = async other => {
    const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
    const joined = await other.join(invite.json.code);
    assert.equal(joined.code, 0, joined.log);
    return other.connect(await other.start().ready());
  };
  const first = await join(await computer("one", undefined, undefined, { called: "Sandbox" }));
  const second = await join(await computer("two", undefined, undefined, { called: "Sandbox" }));
  // Each computer lists all three by one name, itself too.
  for (const ask of [primary, first, second]) {
    for (const [route, rows] of [["kuvo/setup", json => json.computers], ["kuvo/computers", json => json.computers]]) {
      await until(async () => JSON.stringify(rows((await ask("GET", route)).json).map(row => row.name).sort()) === JSON.stringify(["Sandbox", "Sandbox 2", "Studio"]),
        async () => `${route}: ${(await ask("GET", route)).text}`, 30000);
    }
  }
  const { you } = (await second("GET", "kuvo/setup")).json;
  assert.equal((await primary("GET", "kuvo/setup")).json.computers.find(row => row.key === you.key).name, "Sandbox 2");
  // Asked on the main computer or on another one.
  for (const ask of [primary, second]) {
    const refused = await ask("PATCH", `kuvo/computers/${you.key}`, { name: "studio " }, { "x-kuvo-from": "mac" });
    assert.equal(refused.status, 409, refused.text);
    assert.equal(refused.json.message, "Another of your computers is called Studio. Choose another name.");
  }
  assert.equal((await second("GET", "kuvo/setup")).json.computers.find(row => row.key === you.key).name, "Sandbox 2");
});

// Two up-to-date computers: each lists itself and the other as up to date, as their `kuvo/info`
// says (Computers and Settings draw a computer from this row), not as needing an update.
test("up-to-date computers list themselves and each other as up to date", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Studio");
  const other = await computer("Lab");
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = other.connect(await other.start().ready());
  for (const [ask, here, there] of [[primary, "Studio", "Lab"], [member, "Lab", "Studio"]]) {
    const info = await ask("GET", "kuvo/info");
    assert.deepEqual(info.json.compatibility, { state: "open" }, `${here}'s kuvo/info`);
    let rows;
    // (Until it has started its search across your computers, a computer that just started doesn't
    // say it offers it: it's listed as it is once it has.)
    await until(async () => {
      const listed = await ask("GET", "kuvo/computers");
      assert.equal(listed.status, 200, listed.text);
      rows = Object.fromEntries(listed.json.computers.map(row => [row.name, row]));
      assert.deepEqual(rows[here].compatibility, { state: "open" }, `${here} lists itself`);
      return rows[there]?.reach === "connected" && rows[there].compatibility?.state === "open";
    }, () => `${here} never listed ${there} as up to date: ${JSON.stringify(rows?.[there]?.compatibility)}`, 30000);
  }
});

test("solo numbers stay unique when another computer joins", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t);
  const main = await computer("Solo"), lab = await computer("Lab");
  let resident = main.start();
  let ask = main.connect(await resident.ready());
  const setup = (await ask("GET", "kuvo/setup")).json;
  // Check for a late lease request from the single computer.
  await new Promise(resolve => setTimeout(resolve, 2600));
  assert.equal(leases.calls.length, 0, "an idle single computer does not read or renew a relay lease");
  const app = { "x-kuvo-from": "app" };
  const add = async (call, operation) => {
    await queueReady(call);
    const made = await call("POST", "kuvo/work-queue/items", { title: operation, operation: operation.toLowerCase().replaceAll(" ", "-") }, app);
    assert.equal(made.status, 200, made.text);
    return until(async () => (await call("GET", "kuvo/work-queue/items/" + made.json.item.id)).json?.item?.number,
      "the Work Queue item must be numbered", 30000);
  };
  const solo = [await add(ask, "Solo first"), await add(ask, "Solo second")];
  assert.notEqual(solo[0], solo[1]);
  assert.equal(leases.calls.length, 0, "local numbering needs no relay either");
  // Keep a persisted range reserved by a merge, as the number ledger does. The actual
  // merge scenarios belong to setup merging; this proves the bootstrap's high-water mark.
  await resident.stop();
  const queue = path.join(main.home, "run", "work-queue");
  const ledger = savedState(queue, "numbers");
  const from = Math.max(800, ledger.next ?? 1), to = from + 19;
  const required = to + 100;
  saveState(queue, "numbers", { ...ledger, next: to + 1, reserveThrough: required,
    given: { ...ledger.given, "merge:idle-fixture": { by: setup.you.key, from, to, granted: [], at: Date.now() } } });
  resident = main.start();
  ask = main.connect(await resident.ready());
  assert.equal(leases.calls.length, 0, "restarting the solo computer does not claim a lease");
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup)?.high >= required,
    "the first invitation must carry persisted and reserved numbers to the relay", 25000);
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const far = lab.connect(await lab.start().ready());
  const newNumbers = await Promise.all([add(ask, "Main after join"), add(far, "Member after join")]);
  assert.equal(new Set([...solo, ...newNumbers]).size, 4, "joining must never issue an already allocated number");
  assert.ok(newNumbers.every(number => number < from || number > to), "the merge's reserved range stays reserved");
  const member = (await far("GET", "kuvo/setup")).json.you.key;
  const beforeRemoval = leases.leaseFor(setup.setup).high;
  const removed = await ask("DELETE", `kuvo/computers/${member}`, { wipe: false }, { "x-kuvo-from": "mac" });
  assert.equal(removed.status, 200, removed.text);
  await until(() => Object.keys(leases.leaseFor(setup.setup)?.roster ?? {}).join() === setup.you.key,
    "The relay must fence the removed member before the now-solo computer stops renewing.");
  const calls = leases.calls.filter(call => call.computer === setup.you.key).length;
  const after = await add(ask, "Solo after removal");
  assert.ok(![...solo, ...newNumbers].includes(after), "a local number must not reuse a granted number");
  // Watch for a renewal timer left behind after removing the last member.
  await new Promise(resolve => setTimeout(resolve, 2600));
  assert.equal(leases.calls.filter(call => call.computer === setup.you.key).length, calls,
    "The sole remaining main does not renew its relay lease.");
  assert.ok(leases.leaseFor(setup.setup).high >= beforeRemoval, "The relay floor does not go backwards.");
});

test("each computer offers what can be done with it from here", { timeout: 120000 }, async t => {
  const { computer, leases } = await bench(t, { presenceEvents: true });
  const main = await computer("Studio");
  const other = await computer("Lab");
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const alone = await primary("GET", "kuvo/computers");
  assert.equal(alone.status, 200, alone.text);
  // The only computer can't be unlinked, and a test home isn't one that can be wiped from here.
  assert.deepEqual(alone.json.computers.map(row => row.actions.map(action => action.id)), [["rename"]]);
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const labRun = other.start();
  const member = other.connect(await labRun.ready());
  const offered = async (ask, expected) => {
    let last;
    return until(async () => {
      const reply = await ask("GET", "kuvo/computers");
      assert.equal(reply.status, 200, reply.text);
      last = reply.json.computers.map(row => [row.name, row.actions]);
      const rows = Object.fromEntries(last);
      const ids = Object.fromEntries(last.map(([name, actions]) => [name, actions.map(action => action.id)]));
      return JSON.stringify(ids) === JSON.stringify(expected) && rows;
    }, () => `unexpected actions: ${JSON.stringify(last)}`, 30000);
  };
  const handOver = "Lab becomes the main computer first. Then your other computers stop reaching Studio. It keeps running, with its sessions, and you can add it again later.";
  const onMain = await offered(primary, { Studio: ["rename", "remove"], Lab: ["rename", "remove"] });
  assert.deepEqual(onMain.Studio[1].removal, { choices: ["unlink", "wipe"], handOver });
  assert.deepEqual(onMain.Lab[1].removal, { choices: ["unlink", "wipe"] });
  assert.deepEqual(onMain.Lab[1].confirm, { title: "Remove Lab?", label: "Remove",
    message: "Your other computers stop reaching Lab. It keeps running, with its sessions, and you can add it again later." });
  // In a managed setup a member can unlink itself too, and the main hands over first.
  const onMember = await offered(member, { Lab: ["rename", "remove"], Studio: ["rename", "remove"] });
  assert.equal(onMember.Lab[1].label, "Unlink");
  assert.deepEqual(onMember.Studio[0], { id: "rename", label: "Rename" });
  assert.equal(onMember.Studio[1].removal.handOver, handOver);
  // Rename, offered on the member, is made where the names are kept.
  const studioKey = setup.you.key;
  const renamed = await member("PATCH", `kuvo/computers/${studioKey}`, { name: "Studio Mini" }, { "x-kuvo-from": "mac" });
  assert.equal(renamed.status, 200, renamed.text);
  await until(async () => (await primary("GET", "kuvo/setup")).json.computers.find(peer => peer.key === studioKey)?.name === "Studio Mini",
    "The main did not take the rename asked on the member.");
  await offered(member, { Lab: ["rename", "remove"], "Studio Mini": ["rename", "remove"] });
  assert.equal((await member("PATCH", `kuvo/computers/${studioKey}`, { name: "Studio" }, { "x-kuvo-from": "mac" })).status, 200);
  await offered(primary, { Studio: ["rename", "remove"], Lab: ["rename", "remove"] });
  // Connect, on a computer that's away: asked once, it's being reached until it answers.
  const labKey = (await member("GET", "kuvo/setup")).json.you.key;
  await labRun.stop();
  const away = await offered(primary, { Studio: ["rename", "remove"], Lab: ["rename", "connect", "remove"] });
  assert.deepEqual(away.Lab[1], { id: "connect", label: "Connect" });
  const connect = () => primary("POST", `kuvo/computers/${labKey}/connect`, {}, { "x-kuvo-from": "mac" });
  const asked = await connect();
  assert.equal(asked.status, 202, asked.text);
  const listed = await primary("GET", "kuvo/computers");
  assert.equal(listed.json.computers.find(row => row.name === "Lab").reach, "connecting");
  const again = await connect();
  assert.equal(again.status, 409, again.text);
  assert.equal(again.json.message, "Studio is reaching Lab now.");
  const self = await primary("POST", `kuvo/computers/${setup.you.key}/connect`, {}, { "x-kuvo-from": "mac" });
  assert.equal(self.status, 409, self.text);
  assert.equal(self.json.message, "Studio is the computer you're asking.");
});

/** Lab's conversation is on a coding agent, as OpenCode's own conversations are now too.
 * With `codexMessages` it is a Codex one; `seed(home)` adds to it before Lab starts. */
async function conversationPair(t, {
  codexMessages,
  messages = [
    { id: "msg_far", type: "user", time: { created: 1 }, text: "Hello from Lab" },
    { id: "msg_farIdle", type: "idle", outcome: "succeeded", time: { created: 2 } },
  ],
  seed = () => {},
} = {}) {
  const { computer, leases, relay } = await bench(t, { presenceEvents: true, agents: true });
  const main = await computer("Studio");
  const other = await computer("Lab");
  const session = "ses_far";
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  if (codexMessages) {
    seedCodexSession(other.home, session);
    write(path.join(other.home, "agents/sessions", session, "messages.json"), JSON.stringify(codexMessages));
  } else {
    other.agents.seed(session, { title: "Far", messages });
  }
  seed(other.home);
  const labRun = other.start();
  const member = other.connect(await labRun.ready());
  const lab = (await member("GET", "kuvo/setup")).json.you.key;
  const desktop = { "x-kuvo-from": "app" };
  const base = `kuvo/peer-session/${lab}/${session}`;
  const read = (what, timeout) => primary("GET", `${base}/${what}`, undefined, desktop, timeout);
  return { main, other, relay, session, messages: (codexMessages ?? messages).toReversed(), member, labRun, lab, desktop, read };
}

async function livePage(read) {
  let last;
  return until(async () => {
    last = await read("messages?limit=10");
    return last.status === 200 && last.json && !last.json.away && last;
  }, () => `the newest page did not come from Lab: ${last?.status} ${last?.text}`, 30000);
}

test("a conversation on another computer is read live, and from its last copy while that computer is away", { timeout: 120000 }, async t => {
  const { session, messages: seeded, member, labRun, lab, desktop, read } = await conversationPair(t);
  // (A box with Edit and resend, `agents.edit-resend`, says of each of your messages whether it can
  // be: this one, in a folder that isn't a Git repository (its files stay as they are), can, read
  // here or on Lab itself; from the copy kept while Lab is away, it can't. And it says the files
  // each carries, #5557: none here. A turn's end says its line and tone, here none (#5615,
  // f26daf58c).)
  const shown = canEdit => seeded.map(row => row.type === "user" ? { ...row, canEdit, attachments: [] }
    : row.type === "idle" ? { ...row, line: null, tone: null } : row);
  const messages = shown(true);
  let last;
  const live = await livePage(read);
  assert.deepEqual(live.json.data, messages);
  const location = await read("location");
  assert.equal(location.status, 200, location.text);
  assert.equal(location.json.place, "agents");
  const about = await read("session");
  assert.equal(about.status, 200, about.text);
  // Lab reads its own conversation the same way.
  const own = await member("GET", `kuvo/peer-session/here/${session}/messages?limit=10`, undefined, desktop);
  assert.equal(own.status, 200, own.text);
  assert.deepEqual(own.json.data, messages);
  await labRun.stop();
  const kept = await until(async () => {
    last = await read("messages?limit=10");
    return last.status === 200 && last.json.away && last;
  }, () => `the last copy was not answered: ${last?.status} ${last?.text}`, 30000);
  assert.deepEqual(kept.json.data, shown(false));
  assert.equal(kept.json.away.computer.id, lab);
});

// Decode only this fixture's authenticated mail, so the relay can cut exactly one conversation
// part without touching unrelated publications (and count the actual bytes carried).
async function watchParts(pair, inspect) {
  const { main, other, relay } = pair;
  const wire = await loadWire(main.home, main.env);
  const source = readJSON(path.join(other.home, "run/link.json"));
  const destination = readJSON(path.join(main.home, "run/link.json"));
  const from = relayAddress(Buffer.from(source.secret, "base64url"));
  const to = relayAddress(Buffer.from(destination.secret, "base64url"));
  const secret = Buffer.from(destination.key, "base64url");
  const key = wire.publicOf(Buffer.from(source.key, "base64url"));
  return relay.intercept(from, to, ({ payload }) => {
    const frame = wire.readFrame(payload);
    if (frame?.kind !== wire.Frame.mail) return false;
    const mail = JSON.parse(wire.openOneWay(frame.body, secret, key).payload);
    const taken = mail.sessionFollow?.part ? inspect(mail.sessionFollow.part, payload.length) : false;
    if (taken !== "changed") return taken;
    // (Its part as `inspect` left it, sealed as the other computer seals it.)
    const { message } = wire.sealOneWay(Buffer.from(JSON.stringify(mail)), Buffer.from(source.key, "base64url"), wire.publicOf(secret));
    relay.replay({ from, to, payload: wire.frame(wire.Frame.mail, frame.session, message) });
    return true;
  });
}

test("a conversation page that comes together wrong is asked for whole and answered right", {
  timeout: 120000, skip: !hasWire() && "Provide the stored release wire fixture",
}, async t => {
  const pair = await conversationPair(t);
  const right = (await livePage(pair.read)).json;
  assert.equal(right.data.length, 2);
  const bodies = [];
  const unwatch = await watchParts(pair, part => {
    if (!part.body) return false;
    const body = Buffer.from(part.body, "base64");
    const page = JSON.parse(part.rawBytes ? zlib.inflateSync(body) : body);
    bodies.push(page.data);
    if (!page.since) return false;
    // Rows it has, but not the ones that are there.
    part.body = Buffer.from(JSON.stringify({ ...page, data: [[1, 1], [0, 0]] })).toString("base64");
    delete part.rawBytes;
    return "changed";
  });
  try {
    const read = await pair.read("messages?limit=10");
    assert.equal(read.status, 200, read.text);
    assert.deepEqual(read.json, right);
    assert.deepEqual(bodies, [[[0, 1]], right.data], "what changed, then the page whole, once");
  } finally { unwatch(); }
  assert.deepEqual((await pair.read("messages?limit=10")).json, right);
});

test("a multi-megabyte conversation page arrives whole with the same output as its local read", { timeout: 120000, skip: !hasWire() && "Provide the stored release wire fixture" }, async t => {
  const output = "A long command output: ü字\n".repeat(130000);
  const pair = await conversationPair(t, { messages: [{ id: "msg_big", type: "assistant",
    time: { created: 1, completed: 2 }, content: [{ id: "part_big", type: "tool", name: "shell",
      state: { status: "completed", input: { command: "print" }, content: [{ type: "text", text: output }] } }] }] });
  const { session, member, desktop, read } = pair;
  await until(async () => (await read("location")).json?.place === "agents", "Lab's conversation was not announced", 30000);
  let bytes = 0;
  const unwatch = await watchParts(pair, (_, length) => { bytes += length; return false; });
  try {
    const own = await member("GET", `kuvo/peer-session/here/${session}/messages?limit=10`, undefined, desktop);
    const far = await read("messages?limit=10");
    assert.equal(far.status, 200);
    assert.ok(far.json, `the page ended after ${far.bytes.length} bytes without complete JSON`);
    assert.deepEqual(far.json, own.json);
    assert.equal(far.json.data[0].content[0].state.content[0].text, output);
    t.diagnostic(`The ${far.bytes.length}-byte page used ${bytes} bytes of peer mail.`);
    assert.ok(bytes < 128 * 1024, `the relay carried ${bytes} bytes`);
  } finally { unwatch(); }
});

test("the other computer reads the owning computer's plain tool words", { timeout: 120000 }, async t => {
  const calls = [
    ["agent_closeAgent", "Closed a subagent", "Closing a subagent"],
    ["functions.exec", "Ran code", "Running code"],
    ["kuvo-browser_sandbox_ask", "Asked to run a command", "Asking to run a command"],
  ];
  const messages = [{ type: "assistant", id: "msg_words", time: { created: 1, completed: 2 }, agent: "build",
    model: { providerID: codexProvider, id: "gpt-test" },
    content: calls.map(([name], index) => ({ type: "tool", id: `part_${index}`, name,
      state: { status: "completed", input: {}, content: [] } })) }];
  const pair = await conversationPair(t, { codexMessages: messages });
  const { session, member, desktop, read } = pair;
  const far = await livePage(read);
  const own = await member("GET", `kuvo/peer-session/here/${session}/messages?limit=10`, undefined, desktop);
  assert.equal(own.status, 200, own.text);
  assert.deepEqual(far.json.data, own.json.data);
  assert.deepEqual(far.json.data[0].content.map(part => [part.name, part.title, part.doing]), calls);
});

test("a saved Codex conversation with large tool outputs opens on another computer", { timeout: 120000, skip: !hasWire() && "Provide the stored release wire fixture" }, async t => {
  // Mostly repetitive logs, plus distinct lines which don't fit in one compressed block.
  const output = "Saved command output: ü字\n".repeat(100000) + Array.from({ length: 1500 }, (_, index) =>
    createHash("sha256").update(String(index)).digest("hex") + "\n").join("");
  const messages = [{ type: "assistant", id: "msg_big", time: { created: 1, completed: 2 }, agent: "build",
    model: { providerID: codexProvider, id: "gpt-test" }, content: [{ type: "tool", id: "part_big", name: "shell",
      state: { status: "completed", input: { command: "print" }, content: [{ type: "text", text: output }] } }] }];
  const pair = await conversationPair(t, { codexMessages: messages });
  const { session, member, desktop, read } = pair;
  await until(async () => (await read("location")).json?.place === "agents", "the Codex conversation was not announced", 30000);
  let bytes = 0;
  const unwatch = await watchParts(pair, (_, length) => { bytes += length; return false; });
  try {
    const own = await member("GET", `kuvo/peer-session/here/${session}/messages?limit=10`, undefined, desktop);
    const far = await read("messages?limit=10");
    assert.equal(far.status, 200);
    assert.ok(far.json, `the page ended after ${far.bytes.length} bytes without complete JSON`);
    assert.deepEqual(far.json, own.json);
    assert.equal(far.json.data[0].content[0].state.content[0].text, output);
    t.diagnostic(`The ${far.bytes.length}-byte Codex page used ${bytes} bytes of peer mail.`);
    assert.ok(bytes < 128 * 1024, `the relay carried ${bytes} bytes`);
  } finally { unwatch(); }
});

// A long conversation on another computer, opened from here: the first open since its computer
// started. Its newest page comes through the relay, and its computer reads that page, not every row
// it ever kept (a two-week bot's took seconds there, as its whole history was searched first).
test("a long conversation on another computer opens at its newest page, its history left unread", {
  timeout: 120000,
}, async t => {
  // Its oldest row, then whole turns.
  const turns = 6666, rows = 1 + 3 * turns;
  const kept = { type: "assistant", id: "msg_kept", time: { created: 1, completed: 2 }, agent: "build",
    model: { providerID: codexProvider, id: "gpt-test" },
    content: [{ type: "text", text: 'Made :codex-file-citation{path="/w/moon.pdf" purpose="output"} for you.' }] };
  const turn = n => [
    { type: "user", id: `msg_u${n}`, time: { created: 10 + n * 3 }, text: `Turn ${n}: ${"words ".repeat(40)}` },
    { type: "assistant", id: `msg_a${n}`, time: { created: 11 + n * 3, completed: 12 + n * 3 }, agent: "build",
      model: { providerID: codexProvider, id: "gpt-test" }, content: [{ type: "text", text: `Reply ${n}: ${"more words ".repeat(60)}` }] },
    { type: "idle", id: `msg_i${n}`, outcome: "succeeded", time: { created: 12 + n * 3 } },
  ];
  let transcript;
  const pair = await conversationPair(t, { codexMessages: [], seed: home => {
    // Kept as the bridge keeps it, its oldest row an older bridge's Codex reply.
    const folder = path.join(home, "agents/sessions", "ses_far");
    fs.rmSync(path.join(folder, "messages.json"));
    transcript = path.join(folder, "messages-v1.sqlite");
    const db = new DatabaseSync(transcript);
    try {
      db.exec(`CREATE TABLE message(position INTEGER PRIMARY KEY, id TEXT, body TEXT NOT NULL, insight TEXT, artifacts TEXT);
        CREATE INDEX message_id ON message(id); PRAGMA user_version=1;`);
      const add = db.prepare("INSERT INTO message(position, id, body) VALUES (?, ?, ?)");
      db.exec("BEGIN");
      add.run(0, kept.id, JSON.stringify(kept));
      let position = 1;
      for (let n = 0; n < turns; n++) for (const row of turn(n)) add.run(position++, row.id, JSON.stringify(row));
      db.exec("COMMIT");
      db.exec("PRAGMA journal_mode=WAL");
    } finally { db.close(); }
  } });
  const { read } = pair;
  await until(async () => (await read("location")).json?.place === "agents", "Studio never heard of Lab's conversation.", 30000);
  const began = performance.now();
  const page = await read("messages?limit=100&order=desc");
  t.diagnostic(`The newest page of ${rows} rows came in ${Math.round(performance.now() - began)} ms.`);
  assert.equal(page.status, 200, page.text);
  assert.equal(page.json.data.length, 100);
  assert.equal(page.json.data[0].id, `msg_i${turns - 1}`);
  assert.ok(page.json.cursor?.next, "there is a way back to the rows before it");
  // Lab read nothing before that page to send it: its oldest row is as it was kept.
  const oldest = () => {
    const db = new DatabaseSync(transcript, { timeout: 10000 });
    try { return JSON.parse(db.prepare("SELECT body FROM message WHERE position = 0").get().body); } finally { db.close(); }
  };
  assert.deepEqual(oldest(), kept);
  // Scrolled back to it, it reads as a reply does now: the file it made shown.
  const first = await read(`messages?limit=10&cursor=${encodeURIComponent("desc:msg_u0")}`);
  assert.equal(first.status, 200, first.text);
  assert.deepEqual(first.json.data.map(row => row.id), ["msg_kept"]);
  assert.deepEqual(first.json.data[0].content.map(part => part.type === "text" ? part.text : `[${part.name} ${part.state.input.path}]`),
    ["Made ", "[kuvo_show_file /w/moon.pdf]", " for you."]);
});

test("a missing conversation chunk fails the reply and keeps the previous complete page", {
  timeout: 120000, skip: !hasWire() && "Provide the stored release wire fixture",
}, async t => {
  const pair = await conversationPair(t);
  await livePage(pair.read);
  const { main, other, member, desktop, session, lab, read } = pair;
  const cached = () => savedCopy(main.home, lab, `conversation/${session}`);
  const before = cached();
  assert.ok(before);
  const output = "New page, not the old one. ".repeat(40000);
  other.agents.script("new turn", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: output } } }]);
  const prompt = await member("POST", `kuvo/agents/api/session/${session}/prompt`, { id: "msg_new", text: "new turn" }, desktop);
  assert.equal(prompt.status, 200, prompt.text);
  const own = await until(async () => {
    const page = await member("GET", `kuvo/peer-session/here/${session}/messages?limit=10`, undefined, desktop);
    assert.equal(page.status, 200, page.text);
    return page.json.data[0]?.type === "idle" && page.json.data.some(row => row.id === "msg_new") && page;
  }, "Lab's turn did not finish", 30000);
  assert.ok(own.json.data.some(row => row.type === "assistant" && row.content.some(part => part.text === output)));
  let seen = 0, dropped = false;
  const unwatch = await watchParts(pair, part => {
    if (part.body && ++seen === 2) { dropped = true; return true; }
    return false;
  });
  try {
    const cut = await read("messages?limit=10");
    assert.equal(cut.status, 503, cut.text);
    assert.deepEqual(cut.json, { message: "The conversation’s computer isn’t answering." });
    assert.ok(dropped, "the relay must have dropped a body part after the first");
    assert.deepEqual(cached(), before);
  } finally { unwatch(); }
  assert.deepEqual((await read("messages?limit=10")).json, own.json);
});

test("an owner whose conversation event source breaks reports failure, not end", {
  timeout: 120000, skip: !hasWire() && "Provide the stored release wire fixture",
}, async t => {
  const pair = await conversationPair(t);
  await livePage(pair.read);
  let headed = false, body = false, terminal;
  const flowed = [];
  const unwatch = await watchParts(pair, part => {
    headed ||= part.status === 200;
    // (Its events come on one zlib stream, or each as it is from an earlier release.)
    if (part.flowing) flowed.push(Buffer.from(part.body, "base64"));
    body ||= Boolean(part.body) && (part.flowing
      ? zlib.inflateSync(Buffer.concat(flowed), { finishFlush: zlib.constants.Z_SYNC_FLUSH })
      : Buffer.from(part.body, "base64")).toString().includes("First event");
    if (part.end || part.failed) terminal = part;
    return false;
  });
  try {
    const result = pair.read("events", 60000).then(reply => ({ reply }), error => ({ error }));
    await until(() => headed, "the owner did not open the events reply");
    const chunk = text => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
    pair.other.agents.script("break the event stream", [
      chunk("First event"),
      { until: "break-stream" },
      chunk("x".repeat(5 * 1024 * 1024)),
    ]);
    const started = await pair.member("POST", `kuvo/agents/api/session/${pair.session}/prompt`,
      { id: "msg_break", text: "break the event stream" }, pair.desktop);
    assert.equal(started.status, 200, started.text);
    await until(() => body, "the owner did not send an event before its source broke");
    pair.other.agents.go("break-stream");
    await until(() => terminal, "the owner did not send its terminal part");
    assert.equal(terminal.end, undefined, "only a complete source sends end");
    assert.equal(terminal.failed, true);
    const { error } = await result;
    assert.notEqual(error?.name, "AbortError", "the broken source, not the request timeout, must end the read");
    assert.match(String(error), /aborted|reset|socket hang up/i);
  } finally { unwatch(); }
});

// #5250, #5166 across computers: Claude Code answers on Lab, you read it from Studio. Its words
// before its last tool calls and after them are both its reply, its thinking stays thinking, and
// thinking reads done once something follows it.
test("a Claude Code turn on another computer reads its words as its reply and its thinking done", {
  timeout: 150000,
}, async t => {
  const binary = boxBinary();
  const { computer, leases } = await bench(t, { agents: true });
  const main = await computer("Studio");
  const other = await computer("Lab", binary, folder => claudeEnvironment(binary, path.join(folder, "box"), isolatedEnv(folder), { turns: true }));
  const session = "ses_farClaude", said = `go ${session}`;
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  // (Lab's conversation, once it's joined: a computer with conversations joins by a merge.)
  const folder = path.join(other.home, "chats");
  fs.mkdirSync(folder, { recursive: true });
  seedClaudeSession(other.home, session, { directory: folder });
  write(path.join(other.env.HOME, "claude-script.json"), JSON.stringify({ [said]: [
    ...streams("$UUID", [
      { type: "thinking", thinking: "Weighing the price feed." },
      { type: "text", text: "Only the price feed needs attention." },
      { type: "tool_use", id: "toolu_1", name: "Bash", input: { command: "ls" } },
    ]),
    { until: "far-go" },
    toolResult("toolu_1", "a.ts"),
    ...streams("$UUID", [{ type: "thinking", thinking: "Now the wake-up." }, { type: "tool_use", id: "toolu_2", name: "Bash", input: { command: "date" } }]),
    toolResult("toolu_2", "Monday"),
    ...streams("$UUID", [{ type: "text", text: "The weekly check moved to Monday." }]),
    result(["$UUID"]),
  ] }));
  const labRun = other.start();
  const member = other.connect(await labRun.ready());
  const lab = (await member("GET", "kuvo/setup")).json.you.key;
  const desktop = { "x-kuvo-from": "app" };
  const read = what => primary("GET", `kuvo/peer-session/${lab}/${session}/${what}`, undefined, desktop);
  await until(async () => (await read("location")).json?.place === "agents", "Studio never heard of Lab's conversation.", 30000);
  // You write from Studio; Lab's Claude Code takes it.
  const sent = await primary("POST", `kuvo/sessions/${session}/delivery?computer=${lab}`, { id: "msg_farClaude", text: said, message: {} }, desktop);
  assert.equal(sent.status, 202, sent.text);
  let rows = [];
  const page = async () => {
    const answer = await read("messages?limit=50");
    rows = answer.status === 200 && Array.isArray(answer.json?.data) ? answer.json.data : [];
    return rows;
  };
  const steps = () => rows.filter(row => row.type === "assistant").sort((a, b) => a.time.created - b.time.created);
  const parts = kind => steps().flatMap(row => row.content.filter(part => part.type === kind));
  // Mid-turn, the command running after it: the thinking before it reads done from Studio.
  await until(async () => (await page(), parts("tool")[0]?.state.status === "running"),
    () => `the first command never ran: ${JSON.stringify(rows.slice(-3))}\n${labRun.log()}`, 40000);
  assert.equal(parts("reasoning")[0]?.text, "Weighing the price feed.");
  assert.ok(parts("reasoning")[0].time?.completed, JSON.stringify(parts("reasoning")));
  const open = () => primary("GET", `kuvo/sessions/${session}/open?limit=50`, undefined, desktop);
  const working = await open();
  assert.equal(working.status, 200, working.text);
  assert.equal(working.json.running, true, working.text);
  write(path.join(other.env.HOME, "far-go"), "");
  await until(async () => (await page()).some(row => row.type === "idle"),
    () => `the turn never ended: ${JSON.stringify(rows.slice(-3))}\n${labRun.log()}`, 40000);
  assert.deepEqual(parts("text").map(part => part.text), ["Only the price feed needs attention.", "The weekly check moved to Monday."]);
  assert.deepEqual(parts("reasoning").map(part => part.text), ["Weighing the price feed.", "Now the wake-up."]);
  for (const part of parts("reasoning")) assert.ok(part.time?.completed, JSON.stringify(part));
  // The owner has ended (not just put the last reply on disk). An open
  // triggered by that end must not restore Working from a lagging list.
  await until(async () => {
    const active = await member("GET", "kuvo/agents/api/session/active", undefined, desktop);
    return active.status === 200 && !active.json.data[session];
  }, "Lab still says the ended turn runs");
  const ended = await open();
  assert.equal(ended.status, 200, ended.text);
  assert.equal(ended.json.running, false, ended.text);
  assert.ok(ended.json.data.some(row => row.type === "idle"), ended.text);
});

for (const edit of [false, true, "away"]) test(edit === "away" ? "A conversation offers Edit only while its owning computer is reachable" : (edit ? "Edit and resend" : "Undo") + " from Studio restores the files and conversation on its owning computer Lab", {
  timeout: 150000, skip: edit !== "away" && !hasWire(),
}, async t => {
  const binary = boxBinary();
  const { computer, leases, relay } = await bench(t, { agents: true });
  const main = await computer("Studio");
  const other = await computer("Lab", binary, folder => claudeEnvironment(binary, path.join(folder, "box"), isolatedEnv(folder), { turns: true }));
  if (process.platform === "win32") {
    other.env.PATH += path.delimiter + path.dirname(execFileSync("where.exe", ["git"], { encoding: "utf8" }).trim().split(/\r?\n/)[0]);
  }
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "Studio did not claim its lease.");
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);

  const session = "ses_farUndo", folder = path.join(other.home, "project");
  const local = path.join(main.home, "project");
  fs.mkdirSync(folder, { recursive: true });
  fs.mkdirSync(local, { recursive: true });
  execFileSync("git", ["-C", folder, "init", "-q"], { env: other.env });
  const file = path.join(folder, "a.txt"), localFile = path.join(local, "a.txt");
  write(file, "first\n");
  write(localFile, "Studio stays as it is\n");
  seedClaudeSession(other.home, session, { directory: folder });
  write(path.join(other.env.HOME, "claude-script.json"), JSON.stringify({
    "First": [...streams("$UUID", [{ type: "text", text: "First reply." }]), result(["$UUID"])],
    "Second": changesFiles("Working.", "undo-go"),
    "Continue": [...streams("$UUID", [{ type: "text", text: "Continued." }]), result(["$UUID"])],
  }));
  const labRun = other.start();
  const member = other.connect(await labRun.ready());
  const laptop = edit === "away" ? null : await relayDesktop(t, relay, other, member, Buffer.alloc(32, 96), 419, "Studio desktop", { pairOn: primary });
  const route = "kuvo/agents/api/session/" + session;
  const ask = (method, suffix, body) => laptop ? laptop.ask(method, route + suffix, body) : member(method, route + suffix, body, { "x-kuvo-from": "app" });
  const rows = async () => (await ask("GET", "/message?order=asc")).json?.data ?? [];
  const send = async (id, text) => {
    const response = await ask("POST", "/prompt", { id, text });
    assert.equal(response.status, 200, JSON.stringify(response));
  };
  const finished = async count => until(async () => (await rows()).filter(row => row.type === "idle").length >= count, () => labRun.log(), 40000);
  await send("msg_farFirst", "First");
  await finished(1);
  await send("msg_farSecond", "Second");
  await until(async () => JSON.stringify(await rows()).includes("Working."), () => labRun.log(), 40000);
  write(file, "second\n");
  write(path.join(other.env.HOME, "undo-go"), "");
  await finished(2);
  await until(() => undoNoted(path.join(other.home, "agents/sessions", session), "msg_farSecond"), "Lab's snapshot did not finish.");
  const status = await ask("GET", "/revert/status/msg_farSecond");
  assert.equal(status.status, 200, JSON.stringify(status));
  assert.deepEqual(status.json.data, { canRestoreFiles: true, canRestoreConversation: true, paths: ["a.txt"] });
  if (edit === "away") {
    const read = what => primary("GET", `kuvo/peer-session/${memberKey}/${session}/${what}`, undefined, { "x-kuvo-from": "app" });
    const memberKey = (await member("GET", "kuvo/setup")).json.you.key;
    const live = await livePage(read);
    assert.equal(live.json.data.find(row => row.id === "msg_farSecond").canEdit, true);
    await labRun.stop();
    const kept = await until(async () => {
      const page = await read("messages?limit=10");
      return page.status === 200 && page.json.away && page;
    }, "The last copy was not answered.", 30000);
    assert.equal(kept.json.data.find(row => row.id === "msg_farSecond").canEdit, false);
    return;
  }
  if (!edit) {
    const undo = await ask("POST", "/revert/stage", { messageID: "msg_farSecond" });
    assert.equal(undo.status, 200, JSON.stringify(undo));
    assert.equal(undo.json.data.canRestoreFiles, true);
    assert.equal(fs.readFileSync(file, "utf8"), "first\n");
    assert.equal(fs.readFileSync(localFile, "utf8"), "Studio stays as it is\n");
    assert.equal((await ask("GET", "")).json.data.revert.messageID, "msg_farSecond");
    assert.equal((await ask("DELETE", "/revert")).status, 200);
    assert.equal(fs.readFileSync(file, "utf8"), "second\n");
    assert.equal((await ask("GET", "")).json.data.revert ?? null, null);
    assert.equal((await ask("POST", "/revert/stage", { messageID: "msg_farSecond" })).status, 200);
  } else {
    assert.equal((await rows()).find(row => row.id === "msg_farSecond").canEdit, true);
  }
  // The stand-in matches the first scripted line of a prompt. The fresh
  // native thread also gets the surviving prior conversation, so remove
  // the earlier scripts before asking it to continue.
  write(path.join(other.env.HOME, "claude-script.json"), JSON.stringify({
    "Continue": [...streams("$UUID", [{ type: "text", text: "Continued." }]), result(["$UUID"])],
  }));
  if (edit) {
    const response = await ask("POST", "/edit-resend", { messageID: "msg_farSecond", id: "msg_farContinue", text: "Continue" });
    assert.equal(response.status, 200, JSON.stringify(response));
    assert.equal((await ask("GET", "")).json.data.revert ?? null, null);
    assert.equal(fs.readFileSync(localFile, "utf8"), "Studio stays as it is\n");
  } else await send("msg_farContinue", "Continue");
  let last = [];
  const final = await until(async () => {
    last = await rows();
    return last.some(row => row.type === "idle") && JSON.stringify(last).includes("Continued.") && last;
  }, () => ["Lab's conversation did not continue.", JSON.stringify(last), labRun.log(),
    fs.existsSync(path.join(other.env.HOME, "claude-heard.jsonl")) ? fs.readFileSync(path.join(other.env.HOME, "claude-heard.jsonl"), "utf8").slice(-10000) : ""].join("\n"), 40000);
  assert.deepEqual(final.filter(row => row.type === "user").map(row => row.id).sort(), ["msg_farContinue", "msg_farFirst"]);
  assert.ok(JSON.stringify(final).includes("First reply."));
  const heard = fs.readFileSync(path.join(other.env.HOME, "claude-heard.jsonl"), "utf8").trim().split("\n").map(JSON.parse);
  const continuation = heard.filter(row => row.type === "user")
    .flatMap(row => row.message?.content ?? []).find(part => part.text?.includes("User message:\nContinue"));
  assert.ok(continuation?.text.includes("First reply."));
  assert.ok(!continuation.text.includes("Second"));
  assert.equal(fs.readFileSync(file, "utf8"), "first\n");
});
