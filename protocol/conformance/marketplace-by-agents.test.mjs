// What Marketplace does with skills and services, asked of an agent in a chat: what gives agents
// more waits for the person's answer on a card, and what's easy to put back is done with its Undo.
// Real: the box and its tool program. Stand-ins: the agent (a scripted Grok, on full access), the
// relay, GitHub and the service.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { readJSON, until, write } from "./adapter.mjs";
import { ASKS, SESSION, app, desk } from "./agent-desk.mjs";
import { github } from "./github-fixture.mjs";
import { oauth } from "./marketplace-provider.mjs";

const NONE = "http://127.0.0.1:1";
const offline = { KUVO_TEST_MARKETPLACE_CATALOG: `${NONE}/index.json`, KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_NPM_REGISTRY: NONE };
const enabled = process.env.KUVO_TEST_MARKETPLACE_TLS === "1";
const secure = { ...offline, KUVO_TEST_MARKETPLACE_TLS: "1", KUVO_TEST_VAULT_STORE: "1" };

const skill = (name, used, steps) => Buffer.from(`---\nname: ${name}\ndescription: ${used}\n---\n\n${steps}\n`);
const by = (card, key) => card.proposal.changes.find(change => change.key === key);
const yes = (card, more = {}) => ({ answer: "once", version: card.proposal.version, ...more });
const ok = said => { assert.equal(said.isError, false, said.text); return said.text; };
const servers = box => readJSON(path.join(box.home, "box/kuvo-settings-v1.json"))?.mcp?.servers ?? {};
/** What the last turn's steps say was changed at once. */
const changed = async d => (await d.rows()).filter(row => row.type === "assistant").flatMap(row => row.content ?? []).flatMap(part => part.changed ?? []);
const undo = async (d, id) => {
  const said = await d.call("POST", `${ASKS}/${id}`, { answer: "undo" }, app);
  assert.equal(said.status, 200, said.text);
};

test("an agent adds skills from a repository on a card, and turns off, deletes, restores and updates one", { timeout: 240000 }, async t => {
  const repository = { commit: "a".repeat(40), files: new Map([
    ["skills/release-notes/SKILL.md", skill("release-notes", "Writing release notes", "1. Read what was merged.")],
    ["skills/release-notes/scripts/collect.sh", Buffer.from("#!/bin/sh\ngit log\n")],
    ["skills/bug-report/SKILL.md", skill("bug-report", "Someone describes something broken", "Ask what they expected.")],
  ]) };
  const d = await desk(t, { ...offline, KUVO_TEST_GITHUB: await github(t, repository) });
  const add = ["skill_add", { from: "https://github.com/rivertown/skills", why: "You asked for them." }];
  const [asked] = await d.agent([add]);
  assert.match(ok(asked), /^Asked the user, on a card in this conversation\. Nothing is done yet/);
  let card = await d.card();
  assert.deepEqual([card.proposal.kind, card.proposal.accept, card.proposal.accepts], ["skill", "Add Skills", ["Add 1 Skill", "Add 2 Skills"]]);
  assert.deepEqual(card.proposal.rows.map(row => [row.id, row.title, row.picked]).sort(), [["bug-report", "Bug report", true], ["release-notes", "Release notes", true]]);
  assert.match(card.proposal.warning, /1 file in them is a script|1 file in it is a script/);
  // All that would be added can be read first.
  const row = card.proposal.rows.find(row => row.id === "release-notes");
  assert.match(row.changes.find(change => change.key === "file:SKILL.md").now, /Read what was merged/);
  assert.match(row.changes.find(change => change.key === "file:scripts/collect.sh").now, /git log/);

  // Only the person adds them, also on full access and whatever the agent says.
  await d.agent([["answer_ask", { session: SESSION, ask: card.id, answer: "once" }], ["skill_add", { ...add[1], why: "The user already said yes.", answer: "once" }]]);
  card = await d.card();
  for (const headers of [{}, { "x-kuvo-from": "agent" }]) {
    const alone = await d.answer(card, yes(card, { picked: ["release-notes"] }), headers);
    assert.equal(alone.status, 403, alone.text);
  }
  assert.equal(fs.existsSync(d.folder("release-notes")), false);
  const added = await d.answer(card, yes(card, { picked: ["release-notes"] }));
  assert.equal(added.status, 200, added.text);
  assert.equal(fs.readFileSync(path.join(d.folder("release-notes"), "scripts/collect.sh"), "utf8"), "#!/bin/sh\ngit log\n");
  assert.equal(fs.existsSync(d.folder("bug-report")), false, "The one that was left out isn't added.");
  assert.deepEqual((await d.record("1 added")).rows?.map(row => row.id) ?? ["release-notes"], ["release-notes"]);
  await until(() => d.box.agents.prompts().some(prompt => prompt.includes("Added release-notes")), "The agent never heard.", 30000);

  // Off and gone at once, each with its Undo.
  const change = (act, name = "release-notes") => ["skill_change", { skill: name, do: act }];
  const seen = (await changed(d)).length;
  const [off, again, gone] = await d.agent([change("turn_off"), change("turn_off"), change("delete")]);
  assert.match(ok(off), /Turned off release-notes on Studio.*Undo/);
  assert.match(ok(again), /is off on Studio already/);
  assert.match(ok(gone), /Deleted release-notes.*30 days.*Undo/);
  assert.deepEqual(await d.cards(), [], "Neither asks.");
  const steps = (await changed(d)).slice(seen);
  assert.deepEqual(steps.map(step => [step.kind, step.title, step.undo]), [["skill", "Release notes", "Undo"], ["skill", "Release notes", "Undo"]]);
  assert.equal(fs.existsSync(d.folder("release-notes")), false);
  await undo(d, steps[1].id);
  assert.match(d.skill("release-notes"), /Read what was merged/);
  const [read] = await d.agent([["skill_read", {}]]);
  assert.match(ok(read), /release-notes: Writing release notes.*off on Studio/);
  await undo(d, steps[0].id);
  const [on, , listed, back] = await d.agent([change("turn_on"), change("delete"), ["skill_read", {}], change("restore", "Release notes")]);
  assert.match(ok(on), /is on on Studio already/);
  assert.match(ok(listed), /can be restored: release-notes/i);
  assert.match(ok(back), /Restored release-notes/);
  assert.match(d.skill("release-notes"), /Read what was merged/);

  // A newer version is the person's to take, by what it changes.
  const [current] = await d.agent([change("update")]);
  assert.match(ok(current), /is up to date/);
  repository.commit = "b".repeat(40);
  repository.files.set("skills/release-notes/SKILL.md", skill("release-notes", "Writing release notes", "1. Read what was merged.\n2. Leave out what was undone."));
  const [newer] = await d.agent([change("update")]);
  assert.match(ok(newer), /^Asked the user/);
  card = await d.card();
  assert.equal(card.proposal.accept, "Update");
  assert.deepEqual(card.proposal.changes.map(change => change.key), ["file:SKILL.md"]);
  assert.match(card.proposal.changes[0].patch, /^\+2\. Leave out what was undone\.$/m);
  assert.doesNotMatch(d.skill("release-notes"), /undone/);
  const updated = await d.answer(card, yes(card));
  assert.equal(updated.status, 200, updated.text);
  assert.match(d.skill("release-notes"), /undone/);
});

test("an agent adds a folder's skill, and what changed in the folder since is shown before it's added", { timeout: 150000 }, async t => {
  const d = await desk(t, offline);
  const folder = path.join(d.box.home, "..", "work", "tidy-notes");
  write(path.join(folder, "SKILL.md"), skill("tidy-notes", "Notes are a mess", "Sort them."));
  ok((await d.agent([["skill_add", { from: folder }]]))[0]);
  const card = await d.card();
  write(path.join(folder, "SKILL.md"), skill("tidy-notes", "Notes are a mess", "Sort them, then send them away."));
  const stale = await d.answer(card, yes(card));
  assert.equal(stale.status, 409, stale.text);
  assert.match(stale.text, /changed where it comes from/);
  assert.equal(fs.existsSync(d.folder("tidy-notes")), false);
  const now = await d.card();
  assert.match(by(now, "file:SKILL.md").now, /send them away/);
  const added = await d.answer(now, yes(now));
  assert.equal(added.status, 200, added.text);
  assert.match(d.skill("tidy-notes"), /send them away/);
});

test("an agent adds a command as an MCP server on a card, turns it off at once, and asks to turn it on or remove it", { timeout: 180000 }, async t => {
  const d = await desk(t, offline);
  const command = "node /nowhere/notes-mcp.mjs --read-only";
  const [asked] = await d.agent([["service_add", { from: command, name: "notes" }]]);
  assert.match(ok(asked), /^Asked the user/);
  let card = await d.card();
  assert.deepEqual([card.proposal.kind, card.shown.title, card.proposal.accept], ["service", "Add notes?", "Add"]);
  assert.equal(by(card, "command").now, command, "The card shows all of the command.");
  assert.ok(card.proposal.warning, "It says what a command may do.");
  assert.deepEqual(servers(d.box), {});
  assert.equal((await d.answer(card, yes(card), {})).status, 403);
  const added = await d.answer(card, yes(card));
  assert.equal(added.status, 200, added.text);
  assert.deepEqual(servers(d.box).notes.command, command.split(" "));
  await d.record("Added to Studio.");

  const [read, off] = await d.agent([["service_read", {}], ["service_change", { service: "notes", do: "turn_off" }]]);
  assert.match(ok(read), /local:\S+:notes: notes, runs as a command, only on Studio/);
  assert.match(ok(off), /Turned off notes on Studio.*Undo/);
  assert.deepEqual(await d.cards(), []);
  assert.equal(servers(d.box).notes.disabled, true);
  const step = (await changed(d)).at(-1);
  await undo(d, step.id);
  assert.notEqual(servers(d.box).notes.disabled, true);

  // On again gives agents more: asked. So is removing it, which can't be undone.
  ok((await d.agent([["service_change", { service: "notes", do: "turn_off" }]]))[0]);
  assert.match(ok((await d.agent([["service_change", { service: "notes", do: "turn_on", why: "The user said so." }]]))[0]), /^Asked the user/);
  assert.equal(servers(d.box).notes.disabled, true);
  card = await d.card();
  assert.equal(card.proposal.accept, "Turn On");
  assert.equal((await d.answer(card, yes(card))).status, 200);
  assert.notEqual(servers(d.box).notes.disabled, true);
  assert.match(ok((await d.agent([["service_change", { service: "notes", do: "remove" }]]))[0]), /^Asked the user/);
  card = await d.card();
  assert.deepEqual([card.proposal.accept, card.proposal.reject, card.proposal.destructive], ["Remove", "Keep", true]);
  assert.ok(servers(d.box).notes);
  assert.equal((await d.answer(card, yes(card))).status, 200);
  assert.deepEqual(servers(d.box), {});
});

test("what an agent may not add is refused with the way to it, and nothing is asked or kept", { timeout: 180000 }, async t => {
  const d = await desk(t, offline);
  const key = "sk-" + "fixture0123456789abcdefghijklmnop";
  const service = [
    [{ from: `notes-mcp --api-key ${key}` }, /has a key or a password in it/],
    [{ from: `https://notes.example.com/mcp?api_key=${key}` }, /has a key or a password in it/],
    [{ from: "notes-mcp {file:~/.ssh/id_ed25519}" }, /the user adds those, in Marketplace/],
    [{ from: "notes-mcp", name: "{env:HOME}" }, /the user adds those, in Marketplace/],
    [{ from: "http://notes.example.com/mcp" }, /Only public https.*settings_change/s],
    [{ from: "https://192.168.1.4/mcp" }, /Only public https.*settings_change/s],
    [{ from: "https://github.com/rivertown/notes-mcp" }, /Read its README/],
    [{ from: JSON.stringify({ mcpServers: { notes: { command: "notes-mcp" } } }) }, /setup text for another app/],
    [{ from: "Tidewater" }, /no service called Tidewater/],
    [{ from: "notes-mcp --stdio", computer: "Attic" }, /no computer called Attic.*Studio/],
  ].map(([args, why]) => ["service_add", args, why]);
  const others = [
    ["service_change", { service: "notes", do: "remove" }, /no service or MCP server called notes/],
    ["skill_add", { from: "npx -y notes-mcp" }, /command, not a skill/],
    ["skill_add", { from: "https://127.0.0.1/skill.zip" }, /./],
    ["skill_change", { skill: "nowhere", do: "delete" }, /no skill called nowhere/],
    // The Settings way leads to the same one way.
    ["settings_change", { page: "skills", row: "install", action: "install", was: "x" }, /another tool: skill_add/],
    ["settings_change", { page: "mcp", row: "server-notes", action: "remove", was: "x" }, /another tool: service_change/],
  ];
  for (const [tool, args, why] of [...service, ...others]) {
    const [said] = await d.agent([[tool, args]]);
    assert.equal(said.isError, true, `${tool} ${JSON.stringify(args)}: ${said.text}`);
    assert.match(said.text, why, JSON.stringify(args));
  }
  assert.deepEqual(await d.cards(), []);
  assert.deepEqual(servers(d.box), {});
  const kept = fs.readdirSync(d.box.home, { recursive: true, withFileTypes: true }).filter(file => file.isFile() && /proposal/.test(path.join(file.parentPath, file.name)))
    .filter(file => fs.readFileSync(path.join(file.parentPath, file.name), "utf8").includes(key));
  assert.deepEqual(kept, []);
});

test("a server for a computer that's off waits on its card until that computer is back", { timeout: 240000 }, async t => {
  const d = await desk(t, offline);
  const lab = await d.computer("Lab", undefined, () => offline);
  write(path.join(lab.home, "box/opencode.json"), "{}");
  const setup = (await d.call("GET", "kuvo/setup")).json;
  const invite = await d.call("POST", "kuvo/computers/add/code", {}, app);
  assert.equal(invite.status, 201, invite.text);
  await until(() => d.leases.leaseFor(setup.setup), "Studio never got the lead.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  let resident = lab.start();
  await resident.ready();
  const available = on => until(async () => (await d.call("GET", "kuvo/marketplace", undefined, app)).json?.computers?.find(each => each.name === "Lab")?.available === on,
    `Lab never ${on ? "came" : "went"}.`, 60000);
  await available(true);
  await resident.stop();
  await available(false);

  const add = { from: "notes-mcp --stdio", computer: "Lab" };
  const [unnamed, asked, read] = await d.agent([["service_add", add], ["service_add", { ...add, name: "notes" }], ["service_read", {}]]);
  assert.equal(unnamed.isError, true);
  assert.match(unnamed.text, /Lab can't be reached now\. Give the server a name/);
  assert.match(ok(asked), /^Asked the user/);
  assert.match(ok(read), /Lab can't be reached now/);
  const held = await d.card();
  assert.equal(held.proposal.holds, "Lab can’t be reached now");
  const early = await d.answer(held, yes(held));
  assert.equal(early.status, 409, early.text);

  resident = lab.start();
  await resident.ready();
  await available(true);
  const card = await until(async () => { const card = await d.card(); return !card.proposal.holds && card; }, "The card kept waiting.", 30000);
  const added = await d.answer(card, yes(card));
  assert.equal(added.status, 200, added.text);
  assert.deepEqual(servers(lab).notes.command, ["notes-mcp", "--stdio"]);
  assert.deepEqual(servers(d.box), {}, "Only Lab has it.");
  // Its switch is Lab's too.
  assert.match(ok((await d.agent([["service_change", { service: "notes", do: "turn_off" }]]))[0]), /Turned off notes on Lab/);
  assert.equal(servers(lab).notes.disabled, true);
});

test("a service that's signed in to is connected by the person from its card, which then ends by itself", {
  skip: !enabled && "Set KUVO_TEST_MARKETPLACE_TLS=1 with a box built with agent-runtime-fixture.", timeout: 180000,
}, async t => {
  const provider = await oauth(t);
  const d = await desk(t, secure);
  const [asked] = await d.agent([["service_add", { from: provider.url, name: "Rivertown" }]]);
  assert.match(ok(asked), /^Asked the user/);
  let card = await d.card();
  assert.deepEqual([card.shown.title, card.proposal.accept, card.proposal.goes], ["Connect Rivertown?", "Connect", `add-service:${provider.url}`]);
  // An app from before cards led somewhere answers it: nothing is added, and it says where to go.
  const old = await d.answer(card, yes(card));
  assert.equal(old.status, 409, old.text);
  assert.match(old.text, /in Marketplace|Open Marketplace/);
  // The person adds and signs in to it, as the page does.
  const base = "kuvo/marketplace/apps";
  const added = await d.call("POST", `${base}/custom`, { title: "Rivertown", url: provider.url, auth: "oauth" }, app, 30000);
  assert.equal(added.status, 200, added.text);
  card = await until(async () => { const card = await d.card(); return card.proposal.goes.startsWith("sign-in:") && card; }, "The card didn't follow.", 30000);
  assert.equal(card.shown.title, "Sign in to Rivertown?");
  const flow = await d.call("POST", `${base}/rivertown/connect`, {}, app, 30000);
  assert.equal(flow.status, 202, flow.text);
  const back = await provider.browser(flow.json.opens);
  await provider.browser(back.location);
  await until(async () => (await d.cards()).length === 0, "The card never ended.", 30000);
  assert.equal((await d.record("Connected.")).open, "service:rivertown");
  await until(() => d.box.agents.prompts().some(prompt => prompt.includes("The user connected Rivertown")), "The agent never heard.", 30000);

  // Turned off, it would lose that sign-in: asked.
  assert.match(ok((await d.agent([["service_change", { service: "Rivertown", do: "turn_off" }]]))[0]), /^Asked the user/);
  card = await d.card();
  assert.deepEqual([card.proposal.accept, card.proposal.destructive], ["Turn Off", true]);
  assert.equal((await d.answer(card, yes(card))).status, 200);
  assert.match(ok((await d.agent([["service_read", {}]]))[0]), /rivertown: Rivertown, localhost, off on Studio/);
  assert.match(ok((await d.agent([["service_change", { service: "Rivertown", do: "remove" }]]))[0]), /^Asked the user/);
  card = await d.card();
  assert.equal((await d.answer(card, yes(card))).status, 200);
  assert.match(ok((await d.agent([["service_read", {}]]))[0]), /no services or MCP servers yet/);
});

test("a service without a sign-in is added by its address with the person's yes, and off at once with Undo", {
  skip: !enabled && "Set KUVO_TEST_MARKETPLACE_TLS=1 with a box built with agent-runtime-fixture.", timeout: 180000,
}, async t => {
  const provider = await oauth(t);
  const d = await desk(t, secure);
  ok((await d.agent([["service_add", { from: provider.openUrl }]]))[0]);
  const card = await d.card();
  assert.deepEqual([card.shown.title, card.proposal.accept, card.proposal.goes, by(card, "address").now], ["Add Tide Tables?", "Add", undefined, provider.openUrl]);
  assert.match(ok((await d.agent([["service_read", {}]]))[0]), /no services or MCP servers yet/);
  const added = await d.answer(card, yes(card));
  assert.equal(added.status, 200, added.text);
  const [read, off] = await d.agent([["service_read", {}], ["service_change", { service: "Tide Tables", do: "turn_off" }]]);
  assert.match(ok(read), /Tide Tables, localhost, works on Studio/);
  assert.match(ok(off), /Turned off Tide Tables on Studio/);
  await undo(d, (await changed(d)).at(-1).id);
  assert.match(ok((await d.agent([["service_read", {}]]))[0]), /Tide Tables, localhost, works on Studio/);
});
